//! A [`Level`] manages the chunks in one dimension, from the first request
//! for a chunk through its last save.
//!
//! When a player moves, loading tickets change which chunks the level needs.
//! The [generation scheduler](crate::chunk_system::schedule) loads those chunks
//! and runs any missing generation stages. The level makes finished chunks
//! available to gameplay through its loaded chunk map.
//!
//! The loaded chunk map and the [gameplay region map](crate::region) answer
//! different questions. The first tells the caller whether the chunk data is
//! available now. The second tells it which region to acquire before changing
//! the world at that position. A chunk can finish loading in the middle of a
//! tick, so the two maps can briefly disagree. [`Level::maintain_regions`]
//! applies pending changes between gameplay phases.

mod entity_moves;
mod generation_saves;
pub use entity_moves::EntityMove;

use crate::chunk_system::{ChunkListener, ChunkLoading, GenerationSchedule, LevelChannel};
use crate::coordination::{GeneratorSnapshot, WorldCoordinator};
use crate::generation::generator::WorldGenerator;
use crate::lighting::DynamicLightEngine;
use crate::tick::region::{RegionTickScheduler, sample_sections};
use crate::world_info::{Generator, data_files::read_world_gen_settings};
use crate::{
    chunk::{
        ChunkData, ChunkEntityData, ChunkReadingError,
        io::{
            Dirtiable, FileIO, LoadedData,
            converter::{ChunkConversionError, RegionFormat, convert_folder},
            file_manager::{ChunkFileManager, LevelFileIO},
        },
    },
    generation::get_world_gen_with_all_settings,
    tick::{
        ActiveChunks, ChunkTickMerge, OrderedTick, ScheduledTick, TickPriority, order,
        scheduler::ChunkTickScheduler,
    },
    world::WorldPortalExt,
};
use arc_swap::{ArcSwap, ArcSwapOption};
use crossbeam::queue::SegQueue;
use dashmap::{DashMap, Entry};
use pumpkin_config::{chunk::ChunkConfig, lighting::LightingEngineConfig, world::LevelConfig};
use pumpkin_data::biome::Biome;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::{Block, BlockStateId, fluid::Fluid};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_util::world_seed::Seed;
use rustc_hash::{FxBuildHasher, FxHashSet};
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
    thread,
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, trace, warn};
// use tokio::runtime::Handle;
use tokio::{
    select,
    sync::mpsc::{self, Receiver},
    task::JoinHandle,
};
use tokio_util::task::TaskTracker;

const ENTITY_CHUNK_CHANNEL_CAPACITY: usize = 64;

pub type SyncChunk = Arc<ChunkData>;
pub(crate) type ScheduledChunks = Arc<Mutex<FxHashSet<Vector2<i32>>>>;
pub type SyncEntityChunk = Arc<ChunkEntityData>;

#[cfg(test)]
type EntityReadPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Prevent cache eviction between validating destinations and installing a snapshot.
pub struct EntityChunkDestinations<'a> {
    level: &'a Level,
    _read: tokio::sync::RwLockReadGuard<'a, ()>,
    _writes: tokio::sync::MutexGuard<'a, u64>,
}

impl EntityChunkDestinations<'_> {
    /// Activation may have consumed the in-memory records. Read the previous
    /// snapshot under the same exclusion as the pending replacement.
    pub async fn stored_chunk(
        &self,
        pos: Vector2<i32>,
    ) -> Result<Option<SyncEntityChunk>, ChunkReadingError> {
        match self.level.load_single_entity_chunk(pos).await {
            Ok(chunk) => Ok(Some(chunk)),
            Err(ChunkReadingError::ChunkNotExist) => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[must_use]
    pub fn chunk(&self, pos: &Vector2<i32>) -> Option<SyncEntityChunk> {
        self.level.get_entity_chunk_sync(pos)
    }
}

/// Flushes world-owned chunk state (such as live block entities) into `chunk`
/// immediately before it is persisted or unloaded.
pub trait ChunkSaveHook: Send + Sync {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool);
    fn before_world_save(&self) {}

    /// Serialize spawns from chunks that never became active.
    fn finalize_generation(
        self: Arc<Self>,
        chunk: &SyncEntityChunk,
        generated: Vec<crate::generation::entity::GeneratedEntity>,
    ) -> std::io::Result<Vec<pumpkin_nbt::compound::NbtCompound>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadedChunkChange {
    Loaded(Vector2<i32>),
    Unloaded(Vector2<i32>),
}

/// The world drains load events during activation. Other tick phases only
/// need to know whether the set of loaded positions may have changed since
/// they last read it, even if the world already drained the events.
#[derive(Default)]
pub(crate) struct LoadedChunkChanges {
    pending: SegQueue<LoadedChunkChange>,
    revision: AtomicU64,
}

impl LoadedChunkChanges {
    pub(crate) fn push(&self, change: LoadedChunkChange) {
        self.revision.fetch_add(1, Ordering::Release);
        self.pending.push(change);
    }
}

/// Positions in random tick order. Keeping only coordinates lets the level
/// unload or replace a chunk while another region is still finishing its tick.
struct LoadedActiveChunks {
    active: Weak<ActiveChunks>,
    revision: u64,
    positions: Arc<[Vector2<i32>]>,
}

pub type ChunkSaver = LevelFileIO<ChunkData>;

pub type EntitySaver = LevelFileIO<ChunkEntityData>;

/// Holds the loaded chunks, generator, and scheduling state for one dimension.
///
/// Use [`Self::read_chunk_sync`] when the operation only applies to a loaded
/// chunk. [`Self::get_or_fetch_chunk`] can load or generate a missing chunk.
/// Neither method acquires a gameplay region for the caller.
///
/// Call [`Self::shutdown`] before discarding the level so its workers can
/// finish saving chunks.
pub struct Level {
    pub seed: Seed,
    biome_zoom_seed: i64,
    pub world_portal: ArcSwap<Option<Arc<dyn WorldPortalExt>>>,
    pub chunk_save_hook: ArcSwap<Option<Weak<dyn ChunkSaveHook>>>,
    pub level_folder: Arc<LevelFolder>,
    pub lighting_config: LightingEngineConfig,

    /// Supplies ordering values for scheduled updates and parallel entity ticks.
    schedule_tick_counts: AtomicU64,
    /// Level tick the scheduled ticks count from; advanced by `get_tick_data`.
    tick_clock: AtomicI64,

    /// Chunks available to gameplay. A loading ticket can keep a chunk
    /// here after the last player has stopped watching it.
    pub loaded_chunks: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    pub(crate) io_lock: crate::chunk_system::IOLock,
    pub(crate) loaded_chunk_changes: Arc<LoadedChunkChanges>,
    loaded_active_chunks: ArcSwapOption<LoadedActiveChunks>,
    pub(crate) regions: Arc<crate::region::RegionDirectory>,
    pub(crate) unload_reservations: Mutex<UnloadReservations>,
    /// How many scheduled tick dispatches are running. Collecting a tick takes it out of its
    /// chunk, so no chunk may unload until the tick ran. Vanilla unloads only between ticks.
    tick_dispatches: Mutex<usize>,
    loaded_entity_chunks: Arc<DashMap<Vector2<i32>, SyncEntityChunk, FxBuildHasher>>,
    /// Chunks that may hold scheduled ticks. A plain set: iterating a `DashSet` allocates
    /// per shard, every tick. Lock order: `loaded_chunks` shard, this set, then a scheduler.
    pub(crate) scheduled_chunks: ScheduledChunks,
    pub(crate) tick_reservations: crate::tick::delivery::TickReservations,
    /// Entity chunks loaded or unloaded since the last level tick started.
    entity_tick_updates: Mutex<FxHashSet<Vector2<i32>>>,
    /// Chunks whose entities were live at the start of this level tick. Not stored in the
    /// entity chunk, which a cleanup task can evict mid-tick.
    entity_ready_chunks: Mutex<Arc<FxHashSet<Vector2<i32>>>>,
    pub chunk_loading: Mutex<ChunkLoading>,

    chunk_watchers: Arc<DashMap<Vector2<i32>, usize, FxBuildHasher>>,

    pub chunk_saver: Arc<ChunkSaver>,
    entity_saver: Arc<EntitySaver>,
    #[cfg(test)]
    before_entity_publication: Mutex<Option<EntityReadPause>>,
    entity_writes: tokio::sync::Mutex<u64>,
    /// Like Java's pending reads, malformed chunks stay unavailable until reload.
    refused_entity_chunks: dashmap::DashSet<Vector2<i32>>,
    generation_saves: Mutex<generation_saves::PendingBatches>,

    pub(crate) coordinator: WorldCoordinator,
    region_tick_scheduler: Option<RegionTickScheduler>,

    /// Handles runtime lighting updates
    pub light_engine: DynamicLightEngine,

    /// Tracks tasks associated with this world instance
    tasks: TaskTracker,
    pub rt_handle: OnceLock<tokio::runtime::Handle>,
    pub chunk_system_tasks: TaskTracker,
    pub(crate) generation_stopped: CancellationToken,
    /// Notification that interrupts tasks for shutdown
    pub cancel_token: CancellationToken,

    pub shut_down_chunk_system: AtomicBool,
    pub should_save: AtomicBool,
    pub should_unload: AtomicBool,
    /// Whether periodic autosaving is enabled. Toggled by `/save-off` and `/save-on`;
    /// a manual `/save-all` still saves while this is `false`.
    pub save_enabled: AtomicBool,
    /// Number of ticks between autosave checks. If 0, autosave is disabled.
    pub autosave_ticks: u64,

    /// A reset must wait until all earlier disk reads have published or failed.
    /// Never hold a read permit while waiting for a player to drain a channel.
    entity_reads: tokio::sync::RwLock<()>,
    recovered_moves: tokio::sync::OnceCell<()>,

    pub(crate) pending_deletions:
        SegQueue<(Vector2<i32>, oneshot::Sender<oneshot::Receiver<bool>>)>,
    pub level_channel: Arc<LevelChannel>,
    pub thread_tracker: Mutex<Vec<thread::JoinHandle<()>>>,
    pub chunk_listener: Arc<ChunkListener>,
}

/// Ticks due this level tick. Reused between ticks so the buffers keep their capacity.
#[derive(Default)]
pub struct TickData {
    pub block_ticks: Vec<OrderedTick<&'static Block>>,
    pub fluid_ticks: Vec<OrderedTick<&'static Fluid>>,
    pub random_ticks: Vec<RandomTickSample>,
    pub chunks_waiting_for_entities: Vec<Vector2<i32>>,
    scheduled_chunks: Vec<Vector2<i32>>,
    fluid_phase: Option<Arc<FluidPhase>>,
    entity_tick_updates: FxHashSet<Vector2<i32>>,
    merge: ChunkTickMerge,
    pub(crate) sources: Option<Vec<Weak<ChunkData>>>,
    pub(crate) delivery: Option<Arc<crate::tick::delivery::Delivery>>,
}

/// The scheduled tick cutoff and entity readiness at the start of a chunk turn.
pub struct TickSnapshot {
    remaining_blocks: AtomicUsize,
    remaining_fluids: AtomicUsize,
    now: i64,
    entity_ready: Arc<FxHashSet<Vector2<i32>>>,
}

tokio::task_local! {
    static CALLBACK_CLOCK: (*const Level, i64);
}

/// Regions finish their block callbacks independently but share the level's fluid budget.
pub struct FluidPhase {
    snapshot: Arc<TickSnapshot>,
    routes: Arc<crate::region::RegionChunkRoutes>,
    active: Arc<ActiveChunks>,
    deferred: crate::region::DeferredRegions,
}

impl FluidPhase {
    #[must_use]
    pub fn original_region(&self, pos: Vector2<i32>) -> Option<pumpkin_scheduler::RegionRoute> {
        self.routes.region_at(pos)
    }

    /// A late block callback can still schedule a zero-delay fluid for its own turn.
    pub fn run_callbacks(&self, level: &Level, run: impl FnOnce()) {
        CALLBACK_CLOCK.sync_scope((std::ptr::from_ref(level), self.snapshot.now), run);
    }
}

impl TickData {
    pub fn fluid_regions(&self) -> impl Iterator<Item = (Vector2<i32>, Arc<FluidPhase>)> + Clone {
        self.fluid_phase.iter().flat_map(move |phase| {
            self.scheduled_chunks
                .iter()
                .map(move |&pos| (pos, phase.clone()))
        })
    }

    pub fn clear(&mut self) {
        self.delivery = None;
        self.fluid_phase = None;
        self.block_ticks.clear();
        self.fluid_ticks.clear();
        self.random_ticks.clear();
        self.scheduled_chunks.clear();
        self.chunks_waiting_for_entities.clear();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RandomTickSample {
    pub position: BlockPos,
    pub tick_block: bool,
    pub tick_fluid: bool,
}

pub struct LevelFolder {
    pub root_folder: PathBuf,
    pub dim_folder: PathBuf,
    pub region_folder: PathBuf,
    pub entities_folder: PathBuf,
    pub poi_folder: PathBuf,
}

#[derive(Default)]
pub(crate) struct UnloadReservations {
    veins: FxHashSet<Vector2<i32>>,
    fetches: rustc_hash::FxHashMap<Vector2<i32>, usize>,
}

impl UnloadReservations {
    pub(crate) fn contains(&self, pos: Vector2<i32>) -> bool {
        self.veins.contains(&pos) || self.fetches.contains_key(&pos)
    }
}

/// Defers unload of a generated vein's owner while its pending work is
/// recorded, or of a neighboring chunk while water can flow into it.
pub struct VeinOwner<'a> {
    level: &'a Level,
    pos: Vector2<i32>,
}

impl Drop for VeinOwner<'_> {
    fn drop(&mut self) {
        self.level
            .unload_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .veins
            .remove(&self.pos);
    }
}

/// Defers every chunk unload while scheduled ticks run. See [`Level::hold_unloads`].
pub struct UnloadHold<'a>(&'a Level);

impl Drop for UnloadHold<'_> {
    fn drop(&mut self) {
        *self.0.lock_tick_dispatches() -= 1;
    }
}

/// The unload checks, locked so the scheduler can unpublish a chunk before any of them change.
pub(crate) struct UnloadGate<'a> {
    reservations: std::sync::MutexGuard<'a, UnloadReservations>,
    delivering: MutexGuard<'a, rustc_hash::FxHashMap<Vector2<i32>, usize>>,
    tick_dispatches: std::sync::MutexGuard<'a, usize>,
}

impl UnloadGate<'_> {
    pub(crate) fn defers(&self, pos: Vector2<i32>) -> bool {
        *self.tick_dispatches > 0
            || self.reservations.contains(pos)
            || self.delivering.contains_key(&pos)
    }
}

impl LevelFolder {
    pub fn open(
        root_folder: PathBuf,
        dimension: &Dimension,
        chunk_config: &ChunkConfig,
    ) -> Result<Self, ChunkConversionError> {
        let dim_folder = Level::dimension_folder(&root_folder, dimension);
        let region_folder = dim_folder.join("region");
        let entities_folder = dim_folder.join("entities");
        let poi_folder = dim_folder.join("poi");

        std::fs::create_dir_all(&region_folder)?;
        std::fs::create_dir_all(&entities_folder)?;
        std::fs::create_dir_all(&poi_folder)?;

        let target_format = RegionFormat::from_config(chunk_config);
        for folder in [&region_folder, &entities_folder] {
            let stats = convert_folder(folder, chunk_config, true).inspect_err(|err| {
                error!(
                    "Failed converting region files in {} to {} format: {err}",
                    folder.display(),
                    target_format.name()
                );
            })?;
            if stats.regions_converted > 0 {
                info!(
                    "Converted {} region(s) ({} chunk(s)) in {} to {} format",
                    stats.regions_converted,
                    stats.chunks_converted,
                    folder.display(),
                    target_format.name()
                );
            }
        }

        let folder = Self {
            root_folder,
            dim_folder,
            region_folder,
            entities_folder,
            poi_folder,
        };
        folder.recover_chunk_reset(chunk_config)?;
        Ok(folder)
    }

    fn reset_file(&self) -> PathBuf {
        self.dim_folder.join("data/pumpkin_chunk_reset.dat")
    }

    // Check the terrain before generation can reuse the same batch ID.
    fn recover_chunk_reset(&self, config: &ChunkConfig) -> Result<(), ChunkConversionError> {
        use crate::chunk::{
            format::{anvil::AnvilRegion, linear::LinearV2File, pump::PumpFile},
            io::{RegionFile, region_chunk_index, region_of},
        };
        use bytes::{Buf, Bytes};

        fn recover<R: RegionFile>(
            folder: &LevelFolder,
            config: &R::Config,
            mut backup: Bytes,
        ) -> Result<(), ChunkConversionError> {
            use crate::chunk::format::anvil::SingleChunkDataSerializer;

            let pos = Vector2::new(
                backup.try_get_i32().map_err(std::io::Error::other)?,
                backup.try_get_i32().map_err(std::io::Error::other)?,
            );
            let region = region_of(pos);
            let index = region_chunk_index(pos);
            let name = R::file_name(region);
            let terrain = R::open(&folder.region_folder.join(&name), region)?;
            if terrain.has_chunk(index) {
                let mut entities = R::open(&folder.entities_folder.join(name), region)?;
                if !entities.has_chunk(index) {
                    ChunkEntityData::from_bytes(&backup, pos)?;
                    entities.stage_chunk(index, R::encode_chunk(backup, config)?);
                    entities.flush(true)?;
                }
            }
            Ok(())
        }

        let path = self.reset_file();
        let backup = match std::fs::read(&path) {
            Ok(bytes) => Bytes::from(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        match config {
            ChunkConfig::Anvil(config) => recover::<AnvilRegion>(self, config, backup)?,
            ChunkConfig::Linear => recover::<LinearV2File>(self, &(), backup)?,
            ChunkConfig::Pump => recover::<PumpFile>(self, &(), backup)?,
        }
        std::fs::remove_file(path)?;
        Ok(())
    }
}

/// Keeps a chunk loaded while a transfer waits for its destination owner.
#[must_use]
pub struct FetchTicket {
    level: Arc<Level>,
    pos: Vector2<i32>,
}

impl FetchTicket {
    /// A portal exit can move to another chunk after a plugin callback.
    #[must_use]
    pub fn retains(&self, level: &Arc<Level>, pos: Vector2<i32>) -> bool {
        Arc::ptr_eq(&self.level, level) && self.pos == pos
    }
}

impl Drop for FetchTicket {
    fn drop(&mut self) {
        {
            let mut reservations = self
                .level
                .unload_reservations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(count) = reservations.fetches.get_mut(&self.pos) {
                *count -= 1;
                if *count == 0 {
                    reservations.fetches.remove(&self.pos);
                }
            }
        }
        let mut loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loading.remove_force_ticket(self.pos);
        loading.send_change();
    }
}

const fn should_shrink_chunk_map(capacity: usize, len: usize) -> bool {
    // Inserts between the two DashMap reads can push the length past the sampled capacity.
    capacity.saturating_sub(len) >= 4096
}

impl Level {
    pub fn from_root_folder(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
    ) -> std::io::Result<Arc<Self>> {
        let settings = read_world_gen_settings(&root_folder);
        let generator = settings
            .as_ref()
            .and_then(|settings| settings.dimensions.get(dimension.minecraft_name))
            .map(|settings| &settings.generator);
        Self::from_root_folder_with_generator(level_config, root_folder, seed, dimension, generator)
            .map_err(|err| match err {
                ChunkConversionError::Io(err) => err,
                other => std::io::Error::other(other),
            })
    }

    /// Opens a level with the generator selected by the caller.
    pub fn from_root_folder_with_generator(
        level_config: &LevelConfig,
        root_folder: PathBuf,
        seed: i64,
        dimension: Dimension,
        generator: Option<&Generator>,
    ) -> Result<Arc<Self>, ChunkConversionError> {
        let world_gen = Self::configured_generator(Seed(seed as u64), dimension, generator);
        let folder = LevelFolder::open(root_folder, world_gen.dimension(), &level_config.chunk)?;
        Ok(Self::from_folder_with_world_generator(
            level_config,
            folder,
            world_gen,
        ))
    }

    /// Resolves vanilla generation settings without opening or converting world storage.
    #[must_use]
    pub fn configured_generator(
        seed: Seed,
        dimension: Dimension,
        generator: Option<&Generator>,
    ) -> Arc<WorldGenerator> {
        let mut is_flat = false;
        let mut flat_layers = Vec::new();
        let mut flat_biome = "minecraft:plains".to_string();
        let mut generator_settings_name: Option<String> = None;
        let mut biome_source: Option<crate::world_info::BiomeSource> = None;
        let mut structure_overrides: Option<Vec<String>> = None;

        if let Some(generator) = generator {
            biome_source.clone_from(&generator.biome_source);

            if generator.generator_type == "minecraft:flat" {
                is_flat = true;
                let flat_settings = generator
                    .settings
                    .as_ref()
                    .and_then(crate::world_info::GeneratorSettings::as_flat_settings)
                    .or_else(|| {
                        crate::world_info::FlatLevelGeneratorPreset::from_name("classic_flat")
                            .map(|p| p.settings)
                    });
                if let Some(flat_settings) = flat_settings {
                    flat_layers = flat_settings.to_flat_layers();
                    structure_overrides = flat_settings.structure_overrides_vec();
                    flat_biome = flat_settings.biome;
                }
            } else if let Some(crate::world_info::GeneratorSettings::Reference(s)) =
                &generator.settings
            {
                generator_settings_name = Some(s.clone());
            }
        }

        Arc::from(get_world_gen_with_all_settings(
            seed,
            dimension,
            is_flat,
            flat_layers,
            flat_biome,
            generator_settings_name.as_deref(),
            biome_source.as_ref(),
            structure_overrides.as_deref(),
        ))
    }

    /// Resolves the actual storage directory, including pre-26.2 layouts.
    #[must_use]
    pub fn dimension_folder(root_folder: &std::path::Path, dimension: &Dimension) -> PathBuf {
        let (namespace, name) = match dimension.minecraft_name.split_once(':') {
            Some((ns, n)) => (ns, n),
            None => ("minecraft", dimension.minecraft_name),
        };

        // 26.2 canonical layout: root_folder/dimensions/<namespace>/<name>
        let canonical_dim_folder = root_folder.join("dimensions").join(namespace).join(name);

        // Check if canonical 26.2 folder exists, or fall back to pre-26.2 legacy folders
        if canonical_dim_folder.exists() {
            canonical_dim_folder
        } else if dimension.minecraft_name == Dimension::OVERWORLD.minecraft_name
            && root_folder.join("region").exists()
        {
            root_folder.to_path_buf()
        } else if dimension.minecraft_name == Dimension::THE_NETHER.minecraft_name
            && root_folder.join("DIM-1").join("region").exists()
        {
            root_folder.join("DIM-1")
        } else if dimension.minecraft_name == Dimension::THE_END.minecraft_name
            && root_folder.join("DIM1").join("region").exists()
        {
            root_folder.join("DIM1")
        } else {
            canonical_dim_folder
        }
    }

    /// Starts the chunk scheduler with the resolved generator and storage.
    #[must_use]
    pub fn from_folder_with_world_generator(
        level_config: &LevelConfig,
        folder: LevelFolder,
        world_gen: Arc<WorldGenerator>,
    ) -> Arc<Self> {
        let seed = Seed(world_gen.seed());
        crate::chunk::io::init_io_pool(level_config.chunk_io_threads);
        let level_folder = Arc::new(folder);

        let chunk_saver = match &level_config.chunk {
            ChunkConfig::Linear => Arc::new(ChunkSaver::Linear(ChunkFileManager::new(()))),
            ChunkConfig::Anvil(config) => {
                Arc::new(ChunkSaver::Anvil(ChunkFileManager::new(config.clone())))
            }
            ChunkConfig::Pump => Arc::new(ChunkSaver::Pump(ChunkFileManager::new(()))),
        };
        let entity_saver = match &level_config.chunk {
            ChunkConfig::Linear => Arc::new(EntitySaver::Linear(ChunkFileManager::new(()))),
            ChunkConfig::Anvil(config) => {
                Arc::new(EntitySaver::Anvil(ChunkFileManager::new(config.clone())))
            }
            ChunkConfig::Pump => Arc::new(EntitySaver::Pump(ChunkFileManager::new(()))),
        };

        let level_channel = Arc::new(LevelChannel::new());
        let thread_tracker = Mutex::new(Vec::new());
        let listener = Arc::new(ChunkListener::new());
        let rt_handle = OnceLock::new();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let _ = rt_handle.set(handle);
        }

        let level_ref = Arc::new(Self {
            seed,
            biome_zoom_seed: crate::biome::hash_seed(seed.0),
            world_portal: ArcSwap::new(Arc::new(None)),
            chunk_save_hook: ArcSwap::new(Arc::new(None)),
            coordinator: WorldCoordinator::new(world_gen),
            region_tick_scheduler: level_config
                .region_tick_scheduler
                .then(RegionTickScheduler::new),
            level_folder,
            lighting_config: level_config.lighting,
            light_engine: DynamicLightEngine::new(),
            chunk_saver,
            entity_saver,
            #[cfg(test)]
            before_entity_publication: Mutex::default(),
            entity_writes: tokio::sync::Mutex::new(0),
            refused_entity_chunks: dashmap::DashSet::new(),
            generation_saves: Mutex::default(),
            schedule_tick_counts: AtomicU64::new(0),
            tick_clock: AtomicI64::new(0),
            loaded_chunks: Arc::default(),
            io_lock: Arc::default(),
            loaded_chunk_changes: Arc::default(),
            loaded_active_chunks: ArcSwapOption::empty(),
            regions: Arc::default(),
            unload_reservations: Mutex::default(),
            tick_dispatches: Mutex::default(),
            loaded_entity_chunks: Arc::default(),
            scheduled_chunks: Arc::default(),
            tick_reservations: Arc::default(),
            entity_tick_updates: Mutex::default(),
            entity_ready_chunks: Mutex::default(),
            chunk_loading: Mutex::new(ChunkLoading::new(level_channel.clone())),
            chunk_watchers: Arc::default(),
            tasks: TaskTracker::new(),
            rt_handle,
            chunk_system_tasks: TaskTracker::new(),
            generation_stopped: CancellationToken::new(),
            cancel_token: CancellationToken::new(),
            shut_down_chunk_system: AtomicBool::new(false),
            should_save: AtomicBool::new(false),
            should_unload: AtomicBool::new(false),
            save_enabled: AtomicBool::new(true),
            autosave_ticks: level_config.autosave_ticks,
            entity_reads: tokio::sync::RwLock::default(),
            recovered_moves: tokio::sync::OnceCell::new(),
            pending_deletions: SegQueue::new(),
            level_channel: level_channel.clone(),
            thread_tracker,
            chunk_listener: listener.clone(),
        });

        GenerationSchedule::create(
            4,
            level_ref.clone(),
            level_channel,
            listener,
            level_ref
                .thread_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_mut(),
        );

        level_ref
    }

    pub(crate) fn chunk_save_hook(&self) -> Option<Arc<dyn ChunkSaveHook>> {
        self.chunk_save_hook
            .load()
            .as_ref()
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// Replaces the generator and waits for the world scheduler to apply the change.
    ///
    /// Both the world runtime and any calling Tokio runtime must be multithreaded.
    /// Asynchronous callers should use [`Self::update_world_gen`] instead.
    pub fn set_world_gen(&self, generator: Arc<WorldGenerator>) -> Result<(), String> {
        self.update_world_gen_sync(None, move |_| Ok((generator, ())))
    }

    /// Applies a generator update from a blocking plugin callback.
    pub fn update_world_gen_sync<T: Send + 'static>(
        &self,
        expected_revision: Option<u64>,
        update: impl FnOnce(&Arc<WorldGenerator>) -> Result<(Arc<WorldGenerator>, T), String>
        + Send
        + 'static,
    ) -> Result<T, String> {
        let runtime = self.world_runtime()?;
        let update = self.update_world_gen(expected_revision, update);
        match tokio::runtime::Handle::try_current() {
            Ok(current)
                if current.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread =>
            {
                Err("synchronous generator changes require a multithreaded runtime".to_string())
            }
            Ok(_) => tokio::task::block_in_place(|| runtime.block_on(update)),
            Err(_) => runtime.block_on(update),
        }
    }

    fn world_runtime(&self) -> Result<tokio::runtime::Handle, String> {
        let runtime = self
            .rt_handle
            .get()
            .cloned()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
            .ok_or_else(|| "world coordination requires an active runtime".to_string())?;
        // A foreign Handle::block_on cannot drive a current-thread runtime.
        if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread {
            return Err("generator changes require a multithreaded world runtime".to_string());
        }
        Ok(runtime)
    }

    /// Applies a short change on the world's multithreaded runtime.
    ///
    /// Supply the revision from [`Self::world_gen_snapshot`] if the change
    /// depends on that configuration. The update fails if another generator
    /// has replaced it. Build the new generator before calling this method
    /// so other world updates can proceed while it is being built.
    pub async fn update_world_gen<T: Send + 'static>(
        &self,
        expected_revision: Option<u64>,
        update: impl FnOnce(&Arc<WorldGenerator>) -> Result<(Arc<WorldGenerator>, T), String>
        + Send
        + 'static,
    ) -> Result<T, String> {
        self.coordinator
            .update(&self.world_runtime()?, expected_revision, update)
            .await
    }

    /// Removes a plugin's overlays during unload, including after the scheduler stops.
    pub fn remove_worldgen_overlays(&self, owner: &str) -> Result<(), String> {
        self.coordinator.remove_overlays(owner)
    }

    /// Changes shared world settings while excluding generator updates and unloading.
    /// The operation must not call plugins, wait for work, or call this method recursively.
    pub fn coordinate_world_sync<T>(&self, operation: impl FnOnce() -> T) -> Result<T, String> {
        self.coordinator.coordinate(operation)
    }

    #[must_use]
    pub fn world_gen(&self) -> Arc<WorldGenerator> {
        self.coordinator.snapshot().generator.clone()
    }

    /// Returns the current generator and revision together.
    ///
    /// Hold on to the snapshot across generation stages. A later call can
    /// return a different generator if a plugin has replaced it.
    #[must_use]
    pub fn world_gen_snapshot(&self) -> Arc<GeneratorSnapshot> {
        self.coordinator.snapshot()
    }

    pub fn spawn_entity_generation(self: &Arc<Self>, pos: Vector2<i32>) {
        if let Ok(_read) = self.entity_reads.try_read() {
            self.empty_entity_chunk(pos);
        }
    }

    fn empty_entity_chunk(&self, pos: Vector2<i32>) -> SyncEntityChunk {
        self.loaded_entity_chunks
            .entry(pos)
            .or_insert_with(|| {
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    ..Default::default()
                })
            })
            .clone()
    }

    /// Starts a task that the level waits for during shutdown.
    ///
    /// Long-running tasks should watch [`Self::cancel_token`] so the level can
    /// finish unloading. Returns `None` if no runtime is available.
    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if let Some(handle) = self.rt_handle.get() {
            Some(self.tasks.spawn_on(task, handle))
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let _ = self.rt_handle.set(handle.clone());
            Some(self.tasks.spawn_on(task, &handle))
        } else {
            None
        }
    }

    /// Waits for this level's generation jobs to finish, including callbacks
    /// that outlast the scheduler's bounded wait. This does not initiate shutdown.
    pub async fn wait_for_generation_shutdown(&self) {
        self.generation_stopped.cancelled().await;
    }

    /// Stops regional work and generator updates, then drains level tasks and flushes saves.
    ///
    /// Release any regions held by the caller first. Shutdown waits for their
    /// running operations to finish before it stops the chunk system.
    pub async fn shutdown(&self) {
        if let Err(err) = self.try_shutdown().await {
            error!(
                "Failed to stop regions for {}: {err}",
                self.level_folder.root_folder.display()
            );
        }
    }

    /// Stops the level only after its regions have drained. A failed drain
    /// must prevent a live world unload from releasing the level's storage.
    pub async fn try_shutdown(&self) -> Result<(), pumpkin_scheduler::SchedulerError> {
        crate::region::RegionDirectory::check_can_drain()?;
        // A region callback may itself be waiting for a chunk.
        self.chunk_listener.close();
        self.regions.close_and_wait().await?;
        let world_id = self.level_folder.root_folder.display();
        info!("Saving level ({})...", world_id);
        self.coordinator.stop();
        if let Some(scheduler) = &self.region_tick_scheduler {
            scheduler.shutdown().await;
        }
        self.cancel_token.cancel();
        self.shut_down_chunk_system.store(true, Ordering::Relaxed);
        self.level_channel.notify();

        self.tasks.close();
        self.chunk_system_tasks.close();

        let handles = {
            let mut lock = self
                .thread_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lock.drain(..).collect::<Vec<_>>()
        };

        let handle_count = handles.len();
        info!("Joining {} threads for {}...", handle_count, world_id);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("Thread-Joiner".into())
            .spawn(move || {
                let mut failed_count = 0;
                for handle in handles {
                    if handle.join().is_err() {
                        failed_count += 1;
                    }
                }
                let _ = tx.send(failed_count);
            });

        match timeout(Duration::from_secs(3), rx).await {
            Ok(Ok(failed_count)) => {
                if failed_count > 0 {
                    warn!(
                        "{} threads failed to join properly for {}.",
                        failed_count, world_id
                    );
                }
            }
            Ok(Err(_)) => {
                warn!("Thread join task panicked for {}.", world_id);
            }
            Err(_) => {
                warn!("Timed out waiting for threads to join for {}.", world_id);
            }
        }

        self.tasks.wait().await;
        self.chunk_system_tasks.wait().await;

        // save all chunks currently in memory
        let chunks_to_write = self
            .loaded_entity_chunks
            .iter()
            .map(|chunk| (*chunk.key(), chunk.value().clone()))
            .collect::<Vec<_>>();
        // A newly activated batch may still need its origin receipt even
        // when there is no final live vehicle snapshot to write.
        if let Err(error) = self
            .sync_generated_entities(chunks_to_write.iter().map(|(_, chunk)| chunk))
            .await
        {
            error!("Failed saving generated entities during shutdown: {error}");
        }
        self.loaded_entity_chunks.clear();

        self.write_entity_chunks(chunks_to_write).await;

        self.flush_all_regions().await;
        Ok(())
    }

    /// Syncs block and entity region files and closes those with no pending I/O.
    pub async fn flush_all_regions(&self) {
        let world_id = self.level_folder.root_folder.display();
        info!("Flushing chunk data to disk for {}...", world_id);
        self.chunk_saver.flush_all().await;
        info!("Flushing entity data to disk for {}...", world_id);
        self.entity_saver.flush_all().await;
    }

    /// Writes region files whose saved chunks have waited long enough.
    pub async fn flush_due_regions(&self) {
        self.chunk_saver.flush_due().await;
        self.entity_saver.flush_due().await;
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.loaded_chunks.len()
    }

    pub fn list_cached(&self) {
        for entry in self.loaded_chunks.iter() {
            debug!("In map: {:?}", entry.key());
        }
    }

    /// Marks chunks as "watched" by a unique player. When no players are watching a chunk,
    /// it is removed from memory. Should only be called on chunks the player was not watching
    /// before
    pub fn mark_chunks_as_newly_watched(&self, chunks: &[Vector2<i32>]) {
        for chunk in chunks {
            self.chunk_watchers
                .entry(*chunk)
                .and_modify(|count| *count = count.saturating_add(1))
                .or_insert(1);
        }
    }

    /// Marks chunks no longer "watched" by a unique player. When no players are watching a chunk,
    /// it is removed from memory. Should only be called on chunks the player was watching before
    pub fn mark_chunks_as_not_watched(
        &self,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) -> Vec<Vector2<i32>> {
        let mut chunks_to_clean = Vec::new();

        for chunk in chunks {
            let chunk = chunk.borrow();
            if let Entry::Occupied(mut entry) = self.chunk_watchers.entry(*chunk) {
                *entry.get_mut() = entry.get().saturating_sub(1);
                if *entry.get() == 0 {
                    entry.remove();
                    chunks_to_clean.push(*chunk);
                }
            }
        }

        chunks_to_clean
    }

    /// Returns whether the chunk should be removed from memory
    #[inline]
    pub fn mark_chunk_as_not_watched(&self, chunk: Vector2<i32>) -> bool {
        !self.mark_chunks_as_not_watched([chunk]).is_empty()
    }

    /// A player watcher or direct loading ticket keeps this chunk's entities in memory.
    pub fn is_chunk_retained(&self, chunk: &Vector2<i32>) -> bool {
        self.chunk_watchers
            .get(chunk)
            .is_some_and(|count| *count != 0)
            || self.has_loading_ticket(*chunk)
    }

    fn has_loading_ticket(&self, chunk: Vector2<i32>) -> bool {
        self.chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ticket
            .contains_key(&chunk)
    }

    pub fn clean_entity_chunks(
        self: &Arc<Self>,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) {
        let chunks_to_process: Vec<_> = chunks
            .into_iter()
            .filter_map(|pos_borrow| {
                let pos = pos_borrow.borrow();
                let watchers = self.chunk_watchers.entry(*pos);
                if matches!(&watchers, Entry::Occupied(entry) if *entry.get() != 0) {
                    return None;
                }

                let loading = self
                    .chunk_loading
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if loading.ticket.contains_key(pos) {
                    return None;
                }

                self.loaded_entity_chunks
                    .get(pos)
                    .map(|chunk| (*pos, chunk.clone()))
            })
            .collect();

        if chunks_to_process.is_empty() {
            return;
        }

        let level = self.clone();
        self.spawn_task(async move {
            debug!("Writing {} entity chunks to disk", chunks_to_process.len());
            let _read = level.entity_reads.read().await;
            let _writes = level.begin_entity_write().await;
            let current = chunks_to_process
                .iter()
                .filter(|(pos, chunk)| {
                    level
                        .get_entity_chunk_sync(pos)
                        .is_some_and(|cached| Arc::ptr_eq(&cached, chunk))
                })
                .cloned()
                .collect();
            if let Err(error) = level
                .write_frozen_entities(current, &FxHashSet::default())
                .await
            {
                error!("Failed to save dormant entity chunks: {error}");
                return;
            }

            for (pos, saved_chunk) in chunks_to_process {
                let watchers = level.chunk_watchers.entry(pos);
                if matches!(&watchers, Entry::Occupied(entry) if *entry.get() != 0) {
                    continue;
                }

                let loading = level
                    .chunk_loading
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if loading.ticket.contains_key(&pos)
                    || saved_chunk.live.load(Ordering::Acquire)
                    || saved_chunk.is_dirty()
                {
                    continue;
                }

                if let Entry::Occupied(entry) = level.loaded_entity_chunks.entry(pos)
                    && Arc::ptr_eq(entry.get(), &saved_chunk)
                    && let Ok(_idle) = saved_chunk.activation_lock.try_lock()
                    && !saved_chunk.live.load(Ordering::Acquire)
                    && !saved_chunk.is_dirty()
                {
                    entry.remove();
                }
            }
        });
    }

    /// Advances the level tick and fills `ticks` (cleared first) with the due random and block
    /// ticks. The fluid ticks come from `collect_fluid_ticks` once the block ticks ran.
    pub fn get_tick_data(
        &self,
        ticks: &mut TickData,
        active_chunks: &FxHashSet<Vector2<i32>>,
        random_tick_speed: i64,
    ) {
        ticks.clear();
        let deferred = crate::region::DeferredRegions::default();
        let Some(samples) =
            self.sample_random_ticks(active_chunks.iter(), random_tick_speed, &deferred)
        else {
            return;
        };
        ticks.random_ticks = samples;
        self.tick_clock.fetch_add(1, Ordering::Relaxed);
        self.apply_entity_tick_updates(ticks);
        self.collect_blocks(
            ticks,
            &self.tick_snapshot(),
            |pos| Self::in_block_ticking_range(pos, active_chunks),
            &deferred,
        );
    }

    /// Keeps scheduled ticks reserved until the last callback releases its claim.
    pub fn collect_chunk_ticks(
        &self,
        active: &Arc<ActiveChunks>,
        speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        self.collect_ticks(active, speed, deferred, None)
    }

    /// Advance once before any independent region can collect this turn, even when all are late.
    pub fn begin_regional_chunk_tick(&self) -> Arc<TickSnapshot> {
        let _reservations = self
            .tick_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.tick_clock.fetch_add(1, Ordering::Relaxed);
        self.apply_entity_tick_updates(&mut TickData::default());
        self.tick_snapshot()
    }

    /// Late regions share the clock and entity snapshot of the regular collection.
    pub fn collect_regional_chunk_ticks(
        &self,
        active: &Arc<ActiveChunks>,
        speed: i64,
        deferred: &crate::region::DeferredRegions,
        snapshot: Arc<TickSnapshot>,
    ) -> TickData {
        self.collect_ticks(active, speed, deferred, Some(snapshot))
    }

    fn collect_ticks(
        &self,
        active: &Arc<ActiveChunks>,
        speed: i64,
        deferred: &crate::region::DeferredRegions,
        snapshot: Option<Arc<TickSnapshot>>,
    ) -> TickData {
        let loaded = self.loaded_active_chunks(active);
        let Some(samples) = self.sample_random_ticks(loaded.iter(), speed, deferred) else {
            return TickData::default();
        };
        let mut ticks = TickData::collect(self, |ticks| {
            let snapshot = snapshot.unwrap_or_else(|| {
                self.tick_clock.fetch_add(1, Ordering::Relaxed);
                self.apply_entity_tick_updates(ticks);
                self.tick_snapshot()
            });
            self.collect_blocks(
                ticks,
                &snapshot,
                |pos| active.in_block_ticking_range(pos),
                deferred,
            );
            if ticks.block_ticks.is_empty() {
                self.drain_chunk_fluids(ticks, &snapshot, |pos| active.in_block_ticking_range(pos));
            } else if self.region_tick_scheduler.is_some() {
                // A fluid-only chunk still needs a turn when another region has a block callback.
                ticks.scheduled_chunks.retain(|pos| {
                    active.in_block_ticking_range(*pos) && self.loaded_chunks.contains_key(pos)
                });
                ticks.fluid_phase = Some(Arc::new(FluidPhase {
                    snapshot,
                    routes: self.regions.tick_route_snapshot(),
                    active: active.clone(),
                    deferred: deferred.clone(),
                }));
            }
        });
        ticks.random_ticks = samples;
        ticks
    }

    /// Collects fluid ticks after block callbacks have had a chance to schedule them.
    pub fn collect_chunk_fluids(
        &self,
        active: &ActiveChunks,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        TickData::collect(self, |ticks| {
            self.collect_fluids(ticks, |pos| active.in_block_ticking_range(pos), deferred);
        })
    }

    /// Collects only the fluid ticks covered by the current region's reservation.
    pub fn collect_region_fluids(&self, phase: &FluidPhase, position: Vector2<i32>) -> TickData {
        let routes = self.regions.tick_route_snapshot();
        let original = phase.original_region(position);
        let Some(route) = routes.region_at(position) else {
            return TickData::default();
        };
        TickData::collect(self, |ticks| {
            self.snapshot_scheduled_chunks(ticks, |pos| {
                !phase.deferred.contains_chunk(pos)
                    && routes.region_at(pos) == Some(route)
                    && phase.original_region(pos) == original
            });
            self.drain_chunk_fluids(ticks, &phase.snapshot, |pos| {
                phase.active.in_block_ticking_range(pos)
            });
        })
    }

    fn sample_random_ticks<'a>(
        &self,
        active_chunks: impl ExactSizeIterator<Item = &'a Vector2<i32>> + Clone,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> Option<Vec<RandomTickSample>> {
        if let Some(scheduler) = &self.region_tick_scheduler {
            // Scheduled ticks use the level clock and merge across chunks.
            static RANDOM_ONLY: std::sync::LazyLock<dashmap::DashSet<Vector2<i32>>> =
                std::sync::LazyLock::new(dashmap::DashSet::new);
            match scheduler.tick_sync_except(
                &self.loaded_chunks,
                &RANDOM_ONLY,
                active_chunks.clone(),
                random_tick_speed.max(0),
                rand::random(),
                deferred,
            ) {
                Ok(ticks) => return Some(ticks.random_ticks),
                Err(pumpkin_scheduler::SchedulerError::Stopped) => return None,
                Err(
                    pumpkin_scheduler::SchedulerError::QueueFull { .. }
                    | pumpkin_scheduler::SchedulerError::QueueBytesFull { .. },
                ) => {}
                Err(err) => {
                    warn!("Collecting ticks serially after regional sampling failed: {err}");
                }
            }
            // A replacement chunk may have more ticking sections. Keep the original
            // allowance for each position so it cannot exhaust another chunk's share.
            let eligible: Vec<_> = active_chunks
                .filter(|pos| !deferred.contains_chunk(**pos))
                .filter_map(|pos| {
                    let chunk = self.loaded_chunks.get(pos)?;
                    let sections = chunk.section.randomly_ticking_mask.load();
                    let count = sections
                        .iter()
                        .map(|word| word.count_ones() as usize)
                        .sum::<usize>();
                    (count != 0).then_some((pos, count))
                })
                .collect();
            let sections = eligible.iter().map(|(_, count)| count).sum();
            let speed = RegionTickScheduler::serial_sample_speed(sections, random_tick_speed);
            return Some(self.sample_serial(eligible.into_iter(), speed, deferred));
        }
        Some(self.sample_serial(
            active_chunks.map(|pos| (pos, usize::MAX)),
            random_tick_speed,
            deferred,
        ))
    }

    fn sample_serial<'a>(
        &self,
        active_chunks: impl ExactSizeIterator<Item = (&'a Vector2<i32>, usize)>,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> Vec<RandomTickSample> {
        let mut random_ticks = Vec::new();
        if random_tick_speed > 0 {
            random_ticks.reserve((active_chunks.len() * 3).next_power_of_two());
        }
        for (pos, section_limit) in active_chunks {
            if deferred.contains_chunk(*pos) {
                continue;
            }
            if let Some(chunk) = self.loaded_chunks.get(pos) {
                sample_sections(
                    chunk.value(),
                    random_tick_speed.max(0),
                    section_limit,
                    rand::random,
                    &mut random_ticks,
                );
            }
        }
        random_ticks
    }

    fn tick_snapshot(&self) -> Arc<TickSnapshot> {
        Arc::new(TickSnapshot {
            remaining_blocks: AtomicUsize::new(crate::tick::MAX_SCHEDULED_TICKS_PER_TICK),
            remaining_fluids: AtomicUsize::new(crate::tick::MAX_SCHEDULED_TICKS_PER_TICK),
            now: self.tick_clock.load(Ordering::Relaxed),
            entity_ready: self.lock_entity_ready_chunks().clone(),
        })
    }

    fn collect_blocks(
        &self,
        ticks: &mut TickData,
        snapshot: &TickSnapshot,
        in_range: impl Fn(Vector2<i32>) -> bool,
        deferred: &crate::region::DeferredRegions,
    ) {
        self.snapshot_scheduled_chunks(ticks, |pos| !deferred.contains_chunk(pos));
        self.collect_due(
            snapshot,
            &snapshot.remaining_blocks,
            in_range,
            &mut ticks.chunks_waiting_for_entities,
            &ticks.scheduled_chunks,
            // Vanilla packs both queues with the level time. The chunk can save while the
            // block ticks run, so the fluid clock must be current before fluid collection.
            |chunk, start_tick| {
                if let Some(now) = start_tick {
                    chunk.fluid_ticks.advance_clock(now);
                }
                &chunk.block_ticks
            },
            &mut ticks.block_ticks,
            &mut ticks.merge,
            ticks.sources.as_mut(),
        );
    }

    /// Fills `ticks.fluid_ticks` with the fluid ticks due this level tick. Call it after the
    /// block ticks ran, like vanilla `ServerLevel.tick`: until then fluid ticks still count as
    /// scheduled, and ones scheduled meanwhile without delay run in this tick.
    pub fn collect_fluid_ticks(
        &self,
        ticks: &mut TickData,
        active_chunks: &FxHashSet<Vector2<i32>>,
    ) {
        self.collect_fluids(
            ticks,
            |pos| Self::in_block_ticking_range(pos, active_chunks),
            &crate::region::DeferredRegions::default(),
        );
    }

    fn collect_fluids(
        &self,
        ticks: &mut TickData,
        in_range: impl Fn(Vector2<i32>) -> bool,
        deferred: &crate::region::DeferredRegions,
    ) {
        ticks.fluid_ticks.clear();
        // Block ticks may have scheduled ticks in new chunks.
        self.snapshot_scheduled_chunks(ticks, |pos| !deferred.contains_chunk(pos));
        self.drain_chunk_fluids(ticks, &self.tick_snapshot(), in_range);
    }

    fn drain_chunk_fluids(
        &self,
        ticks: &mut TickData,
        snapshot: &TickSnapshot,
        in_range: impl Fn(Vector2<i32>) -> bool,
    ) {
        self.collect_due(
            snapshot,
            &snapshot.remaining_fluids,
            in_range,
            &mut ticks.chunks_waiting_for_entities,
            &ticks.scheduled_chunks,
            |chunk, _| &chunk.fluid_ticks,
            &mut ticks.fluid_ticks,
            &mut ticks.merge,
            ticks.sources.as_mut(),
        );

        // Forget chunks without ticks. Enqueue releases the queue lock before registering the
        // chunk, so recheck under the set's lock.
        for &pos in &ticks.scheduled_chunks {
            if let Some(chunk) = self.loaded_chunks.get(&pos) {
                let idle = |chunk: &ChunkData| {
                    !chunk.block_ticks.has_ticks() && !chunk.fluid_ticks.has_ticks()
                };
                if idle(chunk.value()) {
                    let mut scheduled = self.lock_scheduled_chunks();
                    if idle(chunk.value()) {
                        scheduled.remove(&pos);
                    }
                }
            } else if let dashmap::mapref::entry::Entry::Vacant(_entry) =
                self.loaded_chunks.entry(pos)
            {
                self.lock_scheduled_chunks().remove(&pos);
            }
        }
    }

    /// Copies `scheduled_chunks`, sorted so ties between chunks are reproducible. The set lock
    /// must not be held while locking `loaded_chunks`.
    fn snapshot_scheduled_chunks(
        &self,
        ticks: &mut TickData,
        includes: impl Fn(Vector2<i32>) -> bool,
    ) {
        ticks.scheduled_chunks.clear();
        ticks
            .scheduled_chunks
            .extend(self.lock_scheduled_chunks().iter());
        ticks.scheduled_chunks.retain(|pos| includes(*pos));
        ticks
            .scheduled_chunks
            .sort_unstable_by_key(|pos| (pos.x, pos.y));
    }

    /// Vanilla `LevelTicks.tick` for one queue type. A chunk starts counting down its saved
    /// ticks once it is in block ticking range (`startTickingChunk`), and runs due ticks only
    /// while its entities are live too (`tickCheck`); otherwise they wait and run overdue
    /// later. `queue` receives the clock only on the first visit. `merge` orders ticks across chunks like
    /// `drainContainers`.
    #[expect(clippy::too_many_arguments)]
    fn collect_due<T: Hash + Eq + 'static>(
        &self,
        snapshot: &TickSnapshot,
        budget: &AtomicUsize,
        in_range: impl Fn(Vector2<i32>) -> bool,
        waiting_for_entities: &mut Vec<Vector2<i32>>,
        chunks: &[Vector2<i32>],
        queue: fn(&ChunkData, Option<i64>) -> &ChunkTickScheduler<&'static T>,
        out: &mut Vec<OrderedTick<&'static T>>,
        merge: &mut ChunkTickMerge,
        mut sources: Option<&mut Vec<Weak<ChunkData>>>,
    ) {
        let now = snapshot.now;
        for (index, &pos) in chunks.iter().enumerate() {
            let Some(chunk) = self.loaded_chunks.get(&pos) else {
                continue;
            };
            let ticking = in_range(pos);
            if chunk.block_ticks.saved_ticks_will_change(now, ticking)
                || chunk.fluid_ticks.saved_ticks_will_change(now, ticking)
            {
                chunk.mark_dirty(true);
            }
            let queue = queue(chunk.value(), Some(now));
            if !ticking {
                queue.advance_clock(now);
            } else if snapshot.entity_ready.contains(&pos) {
                if let Some(head) = queue.due_head(now) {
                    merge.push(index, head);
                }
            } else if queue.start_ticking(now) {
                waiting_for_entities.push(pos);
            }
        }
        // TickData::collect serializes all batches sharing this level tick.
        let remaining = budget.load(Ordering::Relaxed);
        merge.limit = Some(remaining);
        merge.merge(out, |index, next, ticks, limit| {
            let chunk = self.loaded_chunks.get(&chunks[index])?;
            let before = ticks.len();
            let (head, saved) = queue(chunk.value(), None).drain_due(now, next, ticks, limit);
            if saved {
                chunk.mark_dirty(true);
            }
            if ticks.len() > before
                && let Some(sources) = &mut sources
            {
                sources.extend(std::iter::repeat_n(
                    Arc::downgrade(chunk.value()),
                    ticks.len() - before,
                ));
            }
            head
        });
        budget.store(remaining - out.len(), Ordering::Relaxed);
    }

    /// Vanilla `inBlockTickingRange`: entity ticking chunks (`active_chunks`) and the ring
    /// around them, one level further out.
    #[must_use]
    pub fn in_block_ticking_range(
        pos: Vector2<i32>,
        active_chunks: &FxHashSet<Vector2<i32>>,
    ) -> bool {
        (-1..=1).any(|dx| (-1..=1).any(|dz| active_chunks.contains(&pos.add_raw(dx, dz))))
    }

    #[must_use]
    pub fn are_entities_loaded(&self, pos: Vector2<i32>) -> bool {
        self.lock_entity_ready_chunks().contains(&pos)
    }

    /// Vanilla `areEntitiesLoaded`, as of the start of this level tick.
    fn lock_entity_ready_chunks(&self) -> MutexGuard<'_, Arc<FxHashSet<Vector2<i32>>>> {
        self.entity_ready_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The chunk's entities were loaded or unloaded. Scheduled ticks see it from the next
    /// level tick on.
    pub fn queue_entity_tick_update(&self, pos: Vector2<i32>) {
        self.entity_tick_updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos);
    }

    /// Vanilla applies entity loads and unloads between ticks (`processPendingLoads`,
    /// `processUnloads`), so every phase of one tick sees the same state.
    fn apply_entity_tick_updates(&self, ticks: &mut TickData) {
        std::mem::swap(
            &mut *self
                .entity_tick_updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &mut ticks.entity_tick_updates,
        );
        for pos in ticks.entity_tick_updates.drain() {
            let live = self
                .read_entity_chunk_sync(&pos, |chunk| chunk.live.load(Ordering::Acquire))
                .unwrap_or(false);
            let mut ready = self.lock_entity_ready_chunks();
            if live {
                Arc::make_mut(&mut ready).insert(pos);
            } else {
                Arc::make_mut(&mut ready).remove(&pos);
            }
        }
    }

    fn lock_scheduled_chunks(&self) -> MutexGuard<'_, FxHashSet<Vector2<i32>>> {
        self.scheduled_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Lets the level tick look at this chunk's scheduled ticks.
    pub fn track_scheduled_chunk(&self, pos: Vector2<i32>) {
        self.lock_scheduled_chunks().insert(pos);
    }

    /// Stops looking at a chunk once it has no scheduled ticks left.
    pub fn untrack_idle_chunk(&self, pos: Vector2<i32>) {
        let chunk = self.loaded_chunks.get(&pos);
        let mut scheduled = self.lock_scheduled_chunks();
        if chunk
            .is_none_or(|chunk| !chunk.block_ticks.has_ticks() && !chunk.fluid_ticks.has_ticks())
        {
            scheduled.remove(&pos);
        }
    }

    pub fn clean_entity_chunk(self: &Arc<Self>, chunk: &Vector2<i32>) {
        self.clean_entity_chunks([*chunk]);
    }

    pub fn is_chunk_watched(&self, chunk: &Vector2<i32>) -> bool {
        self.chunk_watchers.get(chunk).is_some()
    }

    pub fn clean_memory(self: &Arc<Self>) -> Vec<Vector2<i32>> {
        self.chunk_watchers.retain(|_, watcher| *watcher != 0);
        let ticketed: FxHashSet<_> = self
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ticket
            .keys()
            .copied()
            .collect();

        // The eviction task locks watchers before entity chunks.
        let mut entity_chunks_to_remove: Vec<_> = self
            .loaded_entity_chunks
            .iter()
            .map(|entry| *entry.key())
            .collect();
        entity_chunks_to_remove
            .retain(|pos| !self.chunk_watchers.contains_key(pos) && !ticketed.contains(pos));

        // We do not clean them here because we want the caller to save any active entities in them first.

        if should_shrink_chunk_map(self.chunk_watchers.capacity(), self.chunk_watchers.len()) {
            self.chunk_watchers.shrink_to_fit();
        }

        if should_shrink_chunk_map(self.loaded_chunks.capacity(), self.loaded_chunks.len()) {
            self.loaded_chunks.shrink_to_fit();
        }

        if should_shrink_chunk_map(
            self.loaded_entity_chunks.capacity(),
            self.loaded_entity_chunks.len(),
        ) {
            self.loaded_entity_chunks.shrink_to_fit();
        }
        entity_chunks_to_remove
    }

    pub async fn get_or_fetch_chunk<R, F: Fn(&SyncChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> R {
        // Preserve the infallible API without publishing or saving a replacement chunk.
        self.try_get_or_fetch_chunk(pos, &f)
            .await
            .unwrap_or_else(|| f(&ChunkData::empty_sync(pos.x, pos.y)))
    }

    /// Fetches a chunk while the calling plugin holds guest admission. If
    /// generation needs a guest callback, fail the wait so the callback can run.
    pub async fn try_get_plugin_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> Option<SyncChunk> {
        if let Some(chunk) = self.read_chunk_sync(&pos, Arc::clone) {
            return Some(chunk);
        }
        self.fetch_chunk(pos, true).await.map(|(chunk, _)| chunk)
    }

    /// Returns None if a saved chunk cannot load, for example when its biome is unavailable.
    pub async fn try_get_or_fetch_chunk<R, F: Fn(&SyncChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> Option<R> {
        if let Some(res) = self.read_chunk_sync(&pos, &f) {
            return Some(res);
        }
        let (chunk, _ticket) = self.fetch_chunk(pos, false).await?;
        Some(f(&chunk))
    }

    /// Adds a loaded chunk and, if it wasn't loaded yet, announces it through
    /// `loaded_chunk_changes`, which also registers its saved ticks.
    pub fn insert_loaded_chunk(&self, pos: Vector2<i32>, chunk: SyncChunk) {
        if self.loaded_chunks.insert(pos, chunk).is_none() {
            self.regions.chunk_changed(pos);
            self.loaded_chunk_changes
                .push(LoadedChunkChange::Loaded(pos));
        }
    }

    /// Returns whether the chunk at `pos` is currently loaded in memory or exists on disk.
    pub async fn is_chunk_generated(&self, pos: Vector2<i32>) -> bool {
        if self.is_chunk_loaded(&pos) {
            return true;
        }
        self.chunk_saver
            .is_chunk_generated(&self.level_folder, pos)
            .await
    }

    async fn saved_generator_at(&self, pos: Vector2<i32>) -> Option<uuid::Uuid> {
        use pumpkin_data::chunk::ChunkStatus;

        if !self.coordinator.has_saved_generators() {
            return None;
        }
        let (tx, mut rx) = mpsc::channel(1);
        self.chunk_saver
            .fetch_chunks(&self.level_folder, &[pos], tx)
            .await;
        let LoadedData::Loaded(chunk) = rx.recv().await? else {
            return None;
        };
        if matches!(chunk.status, ChunkStatus::Full | ChunkStatus::Empty) {
            return None;
        }
        chunk
            .preserved_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_uuid(crate::ProtoChunk::GENERATOR_ID)
    }

    async fn delete_terrain_chunk(&self, pos: Vector2<i32>) -> std::io::Result<bool> {
        let generator = self.saved_generator_at(pos).await;
        let deleted = self
            .chunk_saver
            .try_delete_chunk(&self.level_folder, pos)
            .await?;
        if deleted {
            self.coordinator.replace_partial(generator, None);
            self.generation_saves
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pos);
        }
        Ok(deleted)
    }

    /// Deletes an unloaded chunk (and its entity chunk) from disk storage.
    /// Returns `false` if the chunk is in use, missing, or the level is shutting down.
    pub async fn delete_chunk(&self, pos: Vector2<i32>) -> bool {
        if self.regions.is_closed()
            || self.is_chunk_loaded(&pos)
            || self.cancel_token.is_cancelled()
        {
            return false;
        }
        let (send, accepted) = oneshot::channel();
        self.pending_deletions.push((pos, send));
        self.level_channel.notify();
        Self::await_deletion(&self.cancel_token, accepted).await
    }

    async fn await_deletion(
        cancel: &CancellationToken,
        mut accepted: oneshot::Receiver<oneshot::Receiver<bool>>,
    ) -> bool {
        // Shutdown can cancel a queued request. Once the scheduler hands us the
        // writer's reply, the deletion can still complete during shutdown.
        let result = select! {
            result = &mut accepted => result.ok(),
            () = cancel.cancelled() => {
                accepted.close();
                accepted.try_recv().ok()
            },
        };
        match result {
            Some(result) => result.await.unwrap_or(false),
            None => false,
        }
    }

    /// Called by the chunk writer after earlier saves and before the next load.
    pub(crate) async fn delete_stored_chunk(&self, pos: Vector2<i32>) -> bool {
        let _deletion = self.entity_reads.write().await;
        if let Err(err) = self.recover_entity_moves().await {
            error!("Could not recover entity moves before deleting {pos:?}: {err}");
            return false;
        }
        if self.is_chunk_loaded(&pos) || self.is_chunk_retained(&pos) {
            return false;
        }
        if let Entry::Occupied(entry) = self.loaded_entity_chunks.entry(pos) {
            let chunk = entry.get();
            // A read can leave a clean copy in the cache without activating it.
            if chunk.live.load(Ordering::Acquire)
                || chunk.is_dirty()
                || Arc::strong_count(chunk) != 1
            {
                return false;
            }
            entry.remove();
        }
        self.reset_chunk_files(pos).await.unwrap_or_else(|err| {
            error!("Failed to reset chunk {pos:?}: {err}");
            false
        })
    }

    async fn backup_entity_chunk(&self, chunk: SyncEntityChunk) -> std::io::Result<()> {
        use crate::chunk::{
            format::anvil::SingleChunkDataSerializer,
            io::{run_io, write_file_atomically},
        };
        use bytes::BufMut;

        let path = self.level_folder.reset_file();
        run_io(move || {
            if path.try_exists()? {
                return Err(std::io::Error::other(
                    "An earlier chunk reset needs recovery",
                ));
            }
            let nbt = chunk.to_bytes().map_err(std::io::Error::other)?;
            let mut backup = Vec::with_capacity(8 + nbt.len());
            backup.put_i32(chunk.x);
            backup.put_i32(chunk.z);
            backup.extend_from_slice(&nbt);
            write_file_atomically(&path, &backup, true)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    // The entity read lock serializes resets. Keep the original receipt until
    // the terrain file can no longer replay its generation batch.
    async fn reset_chunk_files(&self, pos: Vector2<i32>) -> std::io::Result<bool> {
        let backup = match self.load_single_entity_chunk(pos).await {
            Ok(chunk) => {
                self.backup_entity_chunk(chunk.clone()).await?;
                chunk
            }
            Err(ChunkReadingError::ChunkNotExist) => {
                return self.delete_terrain_chunk(pos).await;
            }
            Err(err) => return Err(std::io::Error::other(err)),
        };
        let result = async {
            let entities = self
                .entity_saver
                .try_delete_chunk(&self.level_folder, pos)
                .await?;
            let terrain = self.delete_terrain_chunk(pos).await?;
            Ok(terrain || entities)
        }
        .await;
        if result.is_err() {
            backup.mark_dirty(true);
            if let Err(err) = self.sync_entity_chunks(&[(pos, backup.clone())]).await {
                self.cache_entity_chunk(pos, backup);
                return Err(std::io::Error::other(err));
            }
        }
        tokio::fs::remove_file(self.level_folder.reset_file()).await?;
        result
    }

    /// Returns the loaded part of the simulation area in the order used to
    /// assign random tick seeds. The world updates the area with `Arc::make_mut`,
    /// so a weak reference identifies it until a player or forced chunk moves.
    ///
    /// Callers still look up the current chunk before applying an update.
    /// Loads and unloads can happen while a worker waits for its region.
    #[must_use]
    pub fn loaded_active_chunks(&self, active: &Arc<ActiveChunks>) -> Arc<[Vector2<i32>]> {
        const SPARSE_RATIO: usize = 4;

        let revision = self.loaded_chunk_changes.revision.load(Ordering::Acquire);
        if let Some(saved) = self.loaded_active_chunks.load().as_ref()
            && saved.revision == revision
            && std::ptr::eq(saved.active.as_ptr(), Arc::as_ptr(active))
        {
            return saved.positions.clone();
        }

        // Sorting pays off when most of the simulation area is still
        // loading. Otherwise keep the active order and filter in one pass.
        let count = self.loaded_chunk_count();
        let positions: Arc<[_]> = if let Some(order) = active.tick_order()
            && count < active.len() / SPARSE_RATIO
        {
            let mut loaded = Vec::with_capacity(count);
            loaded.extend(self.loaded_chunks.iter().filter_map(|entry| {
                let pos = *entry.key();
                order.get(&pos).map(|&index| (index, pos))
            }));
            loaded.sort_unstable_by_key(|&(index, _)| index);
            loaded.into_iter().map(|(_, pos)| pos).collect()
        } else if count < active.len() {
            let loaded: FxHashSet<_> = self
                .loaded_chunks
                .iter()
                .map(|entry| *entry.key())
                .collect();
            active
                .iter()
                .copied()
                .filter(|pos| loaded.contains(pos))
                .collect()
        } else {
            active
                .iter()
                .copied()
                .filter(|pos| self.is_chunk_loaded(pos))
                .collect()
        };
        self.loaded_active_chunks
            .store(Some(Arc::new(LoadedActiveChunks {
                active: Arc::downgrade(active),
                revision,
                positions: positions.clone(),
            })));
        positions
    }

    /// Drains load and unload notices. A loaded chunk with saved ticks joins the scheduled
    /// chunks, like vanilla `LevelTicks.addContainer`; nothing else would run them.
    pub fn loaded_chunk_changes(&self) -> impl Iterator<Item = LoadedChunkChange> + '_ {
        std::iter::from_fn(|| {
            let change = self.loaded_chunk_changes.pending.pop()?;
            if let LoadedChunkChange::Loaded(pos) = change
                && self
                    .read_chunk_sync(&pos, |chunk| {
                        chunk.block_ticks.has_ticks() || chunk.fluid_ticks.has_ticks()
                    })
                    .unwrap_or(false)
            {
                self.track_scheduled_chunk(pos);
            }
            Some(change)
        })
    }

    #[must_use]
    pub const fn regions(&self) -> &Arc<crate::region::RegionDirectory> {
        &self.regions
    }

    /// Applies pending chunk and member changes to the gameplay region map.
    ///
    /// Call this between gameplay phases, after releasing the level's regions.
    /// A merge or split may have to wait for operations in the old regions
    /// to finish. Calling from inside any region operation returns
    /// [`RegionBusy`](pumpkin_scheduler::SchedulerError::RegionBusy).
    pub async fn maintain_regions(&self) -> Result<(), pumpkin_scheduler::SchedulerError> {
        loop {
            let result = self
                .regions
                .maintain(|position| self.is_chunk_loaded(&position))
                .await;
            // The directory has released its reservations and restored the changes.
            // A nested caller must unwind its own region before it can retry.
            if matches!(
                result,
                Err(pumpkin_scheduler::SchedulerError::RegionDependencyCycle { .. })
            ) && pumpkin_scheduler::RegionContext::current().is_none()
            {
                tokio::task::yield_now().await;
                continue;
            }
            return result;
        }
    }

    /// Rechecks the supplied chunk positions while applying pending region changes.
    ///
    /// Use this after loading chunks whose routes are still missing. The level
    /// checks its cache again in case any of them have already unloaded.
    pub async fn maintain_regions_for(
        &self,
        chunks: impl IntoIterator<Item = Vector2<i32>>,
    ) -> Result<(), pumpkin_scheduler::SchedulerError> {
        for chunk in chunks {
            self.regions.chunk_changed(chunk);
        }
        self.maintain_regions().await
    }

    /// Loads the destination if needed and keeps its force ticket until the caller is done.
    pub async fn retain_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> Option<FetchTicket> {
        self.fetch_chunk(pos, false).await.map(|(_, ticket)| ticket)
    }

    async fn fetch_chunk(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        holds_guest_admission: bool,
    ) -> Option<(SyncChunk, FetchTicket)> {
        if self.cancel_token.is_cancelled() {
            return None;
        }
        // A queued unload may predate the force ticket. Pin publication under
        // the same lock the scheduler holds while it removes a loaded chunk.
        *self
            .unload_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fetches
            .entry(pos)
            .or_default() += 1;
        let recv = self
            .chunk_listener
            .listen_or_loaded(pos, holds_guest_admission, || {
                self.read_chunk_sync(&pos, Arc::clone)
            });
        let ticket = {
            let mut loading = self
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loading.add_force_ticket(pos);
            loading.send_change();
            FetchTicket {
                level: self.clone(),
                pos,
            }
        };
        let chunk = tokio::select! {
            biased;
            () = self.cancel_token.cancelled() => return None,
            result = recv => result.ok()?,
        };
        let chunk = chunk
            .inspect_err(|err| {
                error!("Failed to fetch chunk ({}, {}): {err}", pos.x, pos.y);
            })
            .ok()?;
        Some((chunk, ticket))
    }

    // A read can finish after a newer write and eviction. Checking the cache
    // alone cannot distinguish that case from a first load.
    async fn begin_entity_write(&self) -> tokio::sync::MutexGuard<'_, u64> {
        let mut revision = self.entity_writes.lock().await;
        *revision = revision.wrapping_add(1);
        revision
    }

    async fn publish_entity_read(
        &self,
        pos: Vector2<i32>,
        revision: u64,
        result: Result<SyncEntityChunk, ChunkReadingError>,
    ) -> Result<SyncEntityChunk, ChunkReadingError> {
        let current = self.entity_writes.lock().await;
        if let Some(chunk) = self.get_entity_chunk_sync(&pos) {
            return Ok(chunk);
        }
        let result = if revision == *current {
            result
        } else {
            // Retry once under exclusion so a busy writer cannot starve this read.
            self.load_single_entity_chunk(pos).await
        };
        self.install_entity_read(pos, result)
    }

    fn install_entity_read(
        &self,
        pos: Vector2<i32>,
        result: Result<SyncEntityChunk, ChunkReadingError>,
    ) -> Result<SyncEntityChunk, ChunkReadingError> {
        match result {
            Ok(chunk) => Ok(self.cache_entity_chunk(pos, chunk)),
            Err(ChunkReadingError::ChunkNotExist) => Ok(self.empty_entity_chunk(pos)),
            Err(err) => {
                if err.is_invalid_chunk_data() {
                    self.refused_entity_chunks.insert(pos);
                }
                Err(err)
            }
        }
    }

    async fn load_single_entity_chunk(
        &self,
        pos: Vector2<i32>,
    ) -> Result<SyncEntityChunk, ChunkReadingError> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        self.entity_saver
            .fetch_chunks(&self.level_folder, &[pos], tx)
            .await;

        match rx.recv().await {
            Some(LoadedData::Loaded(chunk)) => Ok(chunk),
            Some(LoadedData::Error((_, err))) => Err(err),
            Some(LoadedData::Missing(_)) => Err(ChunkReadingError::ChunkNotExist),
            None => Err(ChunkReadingError::IoError(std::io::Error::other(
                "Entity read terminated without a result",
            ))),
        }
    }

    fn cache_entity_chunk(&self, pos: Vector2<i32>, chunk: SyncEntityChunk) -> SyncEntityChunk {
        self.loaded_entity_chunks
            .entry(pos)
            .or_insert(chunk)
            .clone()
    }

    #[cfg(test)]
    async fn pause_entity_publication(&self) {
        let hook = self.before_entity_publication.lock().unwrap().take();
        if let Some((paused, resume)) = hook {
            paused.send(()).unwrap();
            resume.await.unwrap();
        }
    }

    pub fn receive_entity_chunks(
        self: &Arc<Self>,
        chunks: Vec<Vector2<i32>>,
    ) -> Receiver<(Weak<ChunkEntityData>, bool)> {
        let (sender, receiver) = mpsc::channel(ENTITY_CHUNK_CHANNEL_CAPACITY);
        let level = self.clone();

        self.spawn_task(async move {
            let cancel_notifier = level.cancel_token.cancelled();

            let fetch_task = async {
                let mut to_fetch = Vec::new();
                let mut cached = Vec::new();
                for pos in chunks {
                    if let Some(chunk) = level.get_entity_chunk_sync(&pos) {
                        cached.push(Arc::downgrade(&chunk));
                    } else if !level.refused_entity_chunks.contains(&pos) {
                        to_fetch.push(pos);
                    }
                }

                // Start disk reads even when the player has filled the delivery
                // channel. Cached chunks still reach the player first.
                let deliver_cached = async {
                    for chunk in cached {
                        sender.send((chunk, false)).await?;
                    }
                    Ok::<_, mpsc::error::SendError<_>>(())
                };
                if to_fetch.is_empty() {
                    let _ = deliver_cached.await;
                } else {
                    let (sent, chunks) =
                        tokio::join!(deliver_cached, level.read_entity_chunks(&to_fetch));
                    if sent.is_err() {
                        return;
                    }
                    for chunk in chunks {
                        if sender.send((chunk, true)).await.is_err() {
                            return;
                        }
                    }
                }
            };

            select! {
                () = cancel_notifier => {},
                () = fetch_task => {}
            }
        });

        receiver
    }

    async fn read_entity_chunks(&self, positions: &[Vector2<i32>]) -> Vec<Weak<ChunkEntityData>> {
        let _read = self.entity_reads.read().await;
        if let Err(err) = self.recover_entity_moves().await {
            error!("Could not recover entity moves before loading chunks: {err}");
            return Vec::new();
        }
        let revision = *self.entity_writes.lock().await;
        let (tx, mut rx) = mpsc::channel(positions.len());
        self.entity_saver
            .fetch_chunks(&self.level_folder, positions, tx)
            .await;
        #[cfg(test)]
        self.pause_entity_publication().await;
        let mut chunks = Vec::with_capacity(positions.len());
        while let Some(data) = rx.recv().await {
            let (pos, result) = match data {
                LoadedData::Loaded(chunk) => (Vector2::new(chunk.x, chunk.z), Ok(chunk)),
                LoadedData::Missing(pos) => (pos, Err(ChunkReadingError::ChunkNotExist)),
                LoadedData::Error((pos, err)) => (pos, Err(err)),
            };
            match self.publish_entity_read(pos, revision, result).await {
                Ok(chunk) => chunks.push(Arc::downgrade(&chunk)),
                Err(err) => error!("Refusing to replace unreadable entity chunk {pos:?}: {err}"),
            }
        }
        chunks
    }

    /// Creates a writable chunk only when no file exists. Snapshots must
    /// leave unreadable files untouched.
    pub async fn load_entity_chunk(
        &self,
        pos: Vector2<i32>,
    ) -> Result<SyncEntityChunk, ChunkReadingError> {
        let _read = self.entity_reads.read().await;
        self.recover_entity_moves().await?;
        if let Some(chunk) = self.loaded_entity_chunks.get(&pos) {
            return Ok(chunk.clone());
        }
        if self.refused_entity_chunks.contains(&pos) {
            return Err(ChunkReadingError::RegionIsInvalid);
        }
        let revision = *self.entity_writes.lock().await;
        let result = self.load_single_entity_chunk(pos).await;
        #[cfg(test)]
        self.pause_entity_publication().await;
        self.publish_entity_read(pos, revision, result).await
    }

    pub async fn get_entity_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> SyncEntityChunk {
        self.load_entity_chunk(pos).await.unwrap_or_else(|err| {
            error!("Refusing to replace unreadable entity chunk {pos:?}: {err}");
            // Uncached placeholders cannot pass the activation or save identity checks.
            Arc::new(ChunkEntityData {
                x: pos.x,
                z: pos.y,
                ..Default::default()
            })
        })
    }

    #[must_use]
    pub fn is_entity_chunk_refused(&self, pos: Vector2<i32>) -> bool {
        self.refused_entity_chunks.contains(&pos)
    }

    #[must_use]
    pub const fn biome_zoom_seed(&self) -> i64 {
        self.biome_zoom_seed
    }

    pub fn get_block_state(&self, position: &BlockPos) -> BlockStateId {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        let id = self
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                )
            })
            .flatten();

        id.unwrap_or(Block::VOID_AIR.default_state.id)
    }

    pub fn set_block_state(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
    ) -> BlockStateId {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.read_chunk_sync(&chunk_coordinate, |chunk| {
            let replaced_block_state_id = chunk.set_block_absolute_y(
                relative.x as usize,
                relative.y,
                relative.z as usize,
                block_state_id,
            );
            if replaced_block_state_id != block_state_id {
                chunk.mark_dirty(true);
            }
            replaced_block_state_id
        })
        .unwrap_or(Block::VOID_AIR.default_state.id)
    }

    /// Persist loaded terrain and entity records before publishing dependent dimension data.
    pub async fn save_chunk_snapshot(
        &self,
        positions: &[Vector2<i32>],
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        let hook = self.chunk_save_hook();
        let mut terrain = Vec::new();
        let mut entities = Vec::new();
        for &pos in positions {
            if let Some(chunk) = self
                .loaded_chunks
                .get(&pos)
                .map(|entry| entry.value().clone())
            {
                if let Some(hook) = &hook {
                    hook.before_chunk_save(&chunk, false);
                }
                terrain.push((pos, chunk));
            } else if self
                .io_lock
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&pos)
            {
                // The unload hook or writer still owns the only copy. A later save can retry.
                return Err(crate::chunk::ChunkWritingError::IoError(
                    std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "Arena chunk is being saved",
                    ),
                ));
            }
            if let Some(chunk) = self.get_entity_chunk_sync(&pos) {
                entities.push((pos, chunk));
            }
        }
        self.save_terrain_chunks(terrain).await?;
        self.chunk_saver.sync_regions(positions).await?;
        let _writes = self.begin_entity_write().await;
        self.write_frozen_entities(entities, &positions.iter().copied().collect())
            .await
    }

    pub async fn write_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncChunk)>) {
        if chunks_to_write.is_empty() {
            return;
        }

        trace!("Sending chunks to ChunkIO {:}", chunks_to_write.len());
        if let Err(error) = self.save_terrain_chunks(chunks_to_write).await {
            error!("Failed writing Chunk to disk {error}");
        }
    }

    /// Keep destinations cached until the caller has installed the entire snapshot.
    /// Only a missing chunk can be created. A failed read must preserve the previous copy.
    pub async fn prepare_entity_chunks(
        self: &Arc<Self>,
        positions: Vec<Vector2<i32>>,
        refused: &mut FxHashSet<Vector2<i32>>,
    ) -> EntityChunkDestinations<'_> {
        let read = self.entity_reads.read().await;
        let recovery = self.recover_entity_moves().await;
        let writes = self.begin_entity_write().await;
        for pos in positions {
            if recovery.is_err() {
                refused.insert(pos);
                continue;
            }
            if self.get_entity_chunk_sync(&pos).is_some() {
                continue;
            }
            if self.refused_entity_chunks.contains(&pos) {
                refused.insert(pos);
                continue;
            }
            let result = self.load_single_entity_chunk(pos).await;
            if self.install_entity_read(pos, result).is_err() {
                refused.insert(pos);
            }
        }
        EntityChunkDestinations {
            level: self,
            _read: read,
            _writes: writes,
        }
    }

    /// Complete a full save before reporting success to the caller.
    pub async fn sync_entity_snapshots(
        &self,
        positions: &[Vector2<i32>],
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        let _writes = self.begin_entity_write().await;
        let captured = positions.iter().copied().collect();
        let chunks = self
            .loaded_entity_chunks
            .iter()
            .filter(|entry| entry.is_dirty())
            .map(|entry| (*entry.key(), entry.value().clone()))
            .collect();
        self.write_frozen_entities(chunks, &captured).await
    }

    // Activation consumes the cached NBT. Neither the encoder nor a deferred
    // retry may observe that mutation after a dormant record was selected.
    async fn write_frozen_entities(
        &self,
        chunks: Vec<(Vector2<i32>, SyncEntityChunk)>,
        captured: &rustc_hash::FxHashSet<Vector2<i32>>,
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        // A cancelled save must leave its inputs eligible for another attempt.
        struct Retry<'a> {
            level: &'a Level,
            sources: Vec<(Vector2<i32>, SyncEntityChunk)>,
        }
        impl Drop for Retry<'_> {
            fn drop(&mut self) {
                for (pos, chunk) in &self.sources {
                    self.level.entity_saver.forget_chunk_hash(*pos);
                    chunk.mark_dirty(true);
                }
            }
        }
        let mut frozen = Vec::new();
        let mut retry = Retry {
            level: self,
            sources: Vec::new(),
        };

        for (pos, chunk) in chunks {
            let data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !chunk.is_dirty() || (chunk.live.load(Ordering::Acquire) && !captured.contains(&pos))
            {
                continue;
            }
            frozen.push((
                pos,
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    data: std::sync::Mutex::new(data.clone()),
                    applied_generation: std::sync::atomic::AtomicU64::new(
                        chunk.applied_generation.load(Ordering::Acquire),
                    ),
                    dirty: AtomicBool::new(true),
                    ..Default::default()
                }),
            ));
            chunk.mark_dirty(false);
            drop(data);
            retry.sources.push((pos, chunk));
        }
        // An uncached checkpoint may still have staged bytes after a failed flush.
        let mut positions: Vec<_> = captured.iter().copied().collect();
        positions.extend(
            retry
                .sources
                .iter()
                .map(|(pos, _)| *pos)
                .filter(|pos| !captured.contains(pos)),
        );
        if positions.is_empty() {
            return Ok(());
        }
        if !frozen.is_empty() {
            self.entity_saver
                .save_chunks(&self.level_folder, frozen)
                .await?;
        }
        self.entity_saver.sync_regions(&positions).await?;
        #[cfg(unix)]
        std::fs::File::open(&self.level_folder.entities_folder)
            .and_then(|dir| dir.sync_all())
            .map_err(crate::chunk::ChunkWritingError::IoError)?;
        retry.sources.clear();
        Ok(())
    }

    /// Checkpoint a returning vehicle without activating or reserializing other entities.
    /// The caller excludes dimension captures until the graph has been registered.
    pub async fn checkpoint_vehicle(
        &self,
        pos: Vector2<i32>,
        merge: impl Fn(&mut Vec<pumpkin_nbt::compound::NbtCompound>),
    ) -> Result<(), ChunkReadingError> {
        let _read = self.entity_reads.read().await;
        self.recover_entity_moves().await?;
        let _writes = self.begin_entity_write().await;
        let io = |error: crate::chunk::ChunkWritingError| {
            ChunkReadingError::IoError(std::io::Error::other(error))
        };
        self.entity_saver.sync_regions(&[pos]).await.map_err(io)?;
        let chunk = match self.load_single_entity_chunk(pos).await {
            Ok(chunk) => chunk,
            Err(ChunkReadingError::ChunkNotExist) => Arc::new(ChunkEntityData {
                x: pos.x,
                z: pos.y,
                data: std::sync::Mutex::default(),
                dirty: AtomicBool::new(true),
                ..Default::default()
            }),
            Err(error) => {
                if error.is_invalid_chunk_data() {
                    self.refused_entity_chunks.insert(pos);
                }
                return Err(error);
            }
        };
        merge(
            &mut chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        chunk.mark_dirty(true);
        // save_chunks can retain a pending write even when its immediate flush
        // fails. Merge before yielding so a queued cleanup or retry cannot
        // replace it with an older cached graph.
        if let Some(cached) = self.get_entity_chunk_sync(&pos) {
            merge(
                &mut cached
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            cached.mark_dirty(true);
        }
        // A previous attempt may have staged the same bytes but failed to sync.
        self.entity_saver.forget_chunk_hash(pos);
        self.entity_saver
            .save_chunks(&self.level_folder, vec![(pos, chunk)])
            .await
            .map_err(io)?;
        self.entity_saver.sync_regions(&[pos]).await.map_err(io)?;
        #[cfg(unix)]
        std::fs::File::open(&self.level_folder.entities_folder)
            .and_then(|dir| dir.sync_all())
            .map_err(ChunkReadingError::IoError)?;
        Ok(())
    }

    pub async fn write_entity_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncEntityChunk)>) {
        if chunks_to_write.is_empty() {
            return;
        }

        let _writes = self.begin_entity_write().await;
        if let Err(error) = self
            .write_frozen_entities(chunks_to_write, &FxHashSet::default())
            .await
        {
            error!("Failed writing entity chunks: {error}");
        }
    }

    /// Save each new batch at its origin before a live snapshot can move its
    /// records to another region file. The caller holds the activation locks.
    pub async fn sync_generated_entities<'a>(
        &self,
        chunks: impl Iterator<Item = &'a SyncEntityChunk>,
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        let _writes = self.begin_entity_write().await;
        let pending = chunks
            .filter(|chunk| chunk.generation_pending_sync.load(Ordering::Acquire))
            .map(|chunk| (Vector2::new(chunk.x, chunk.z), chunk.clone()))
            .collect();
        self.save_entity_chunks(pending).await
    }

    /// Flush destination files before the origin drops its copy of a moved entity.
    pub async fn sync_entity_chunks(
        &self,
        chunks: &[(Vector2<i32>, SyncEntityChunk)],
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        let _writes = self.begin_entity_write().await;
        let positions = chunks.iter().map(|(pos, _)| *pos).collect::<Vec<_>>();
        self.entity_saver
            .save_chunks(&self.level_folder, chunks.to_vec())
            .await?;
        self.entity_saver.sync_regions(&positions).await
    }

    async fn save_entity_chunks(
        &self,
        chunks: Vec<(Vector2<i32>, SyncEntityChunk)>,
    ) -> Result<(), crate::chunk::ChunkWritingError> {
        if chunks.is_empty() {
            return Ok(());
        }
        let mut batches = Vec::new();
        let mut positions = Vec::new();
        for (pos, chunk) in &chunks {
            let batch = chunk.applied_generation.load(Ordering::Acquire);
            if batch != 0
                && (chunk.generation_pending_sync.load(Ordering::Acquire)
                    || self.read_chunk_sync(pos, |terrain| {
                        terrain
                            .generation_entities
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .id
                            == batch
                    }) == Some(true))
            {
                batches.push((chunk.clone(), batch));
                positions.push(*pos);
            }
        }

        self.entity_saver
            .save_chunks(&self.level_folder, chunks)
            .await?;
        if !positions.is_empty() {
            self.entity_saver.sync_regions(&positions).await?;
            for (pos, (chunk, batch)) in positions.into_iter().zip(batches) {
                if chunk.applied_generation.load(Ordering::Acquire) == batch {
                    chunk
                        .generation_pending_sync
                        .store(false, Ordering::Release);
                }
                self.read_chunk_sync(&pos, |terrain| terrain.clear_generated_entities(batch));
            }
        }
        Ok(())
    }

    pub fn is_chunk_loaded(&self, coordinates: &Vector2<i32>) -> bool {
        self.loaded_chunks.contains_key(coordinates)
    }

    /// Reserve before checking identity. The scheduler checks this set and
    /// removes the published chunk in the same critical section.
    /// Returns None if already reserved or no longer published with this
    /// identity. Drop the reservation before awaiting other work.
    #[must_use = "keep the reservation until the generated water update completes"]
    pub fn reserve_vein_owner(&self, owner: &SyncChunk) -> Option<VeinOwner<'_>> {
        let pos = Vector2::new(owner.x, owner.z);
        if !self
            .unload_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .veins
            .insert(pos)
        {
            return None;
        }
        let guard = VeinOwner { level: self, pos };
        (self.read_chunk_sync(&pos, |loaded| Arc::ptr_eq(loaded, owner)) == Some(true))
            .then_some(guard)
    }

    fn lock_tick_dispatches(&self) -> std::sync::MutexGuard<'_, usize> {
        self.tick_dispatches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps every chunk published until the hold drops. Take it before collecting scheduled
    /// ticks and drop it once they ran.
    #[must_use = "unloads resume when the hold drops"]
    pub fn hold_unloads(&self) -> UnloadHold<'_> {
        *self.lock_tick_dispatches() += 1;
        UnloadHold(self)
    }

    /// Whether a tick dispatch is keeping any chunk loaded.
    pub fn unloads_held(&self) -> bool {
        *self.lock_tick_dispatches() > 0
            || !self
                .tick_reservations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
    }

    /// Locks vein reservations before tick dispatches, the order every caller uses.
    pub(crate) fn unload_gate(&self) -> UnloadGate<'_> {
        UnloadGate {
            reservations: self
                .unload_reservations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            tick_dispatches: self.lock_tick_dispatches(),
            delivering: self
                .tick_reservations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        }
    }

    pub fn read_chunk_sync<R, F: FnOnce(&SyncChunk) -> R>(
        &self,
        coordinates: &Vector2<i32>,
        f: F,
    ) -> Option<R> {
        self.loaded_chunks.get(coordinates).map(|x| f(x.value()))
    }

    pub fn read_entity_chunk_sync<R, F: Fn(&SyncEntityChunk) -> R>(
        &self,
        coordinates: &Vector2<i32>,
        f: F,
    ) -> Option<R> {
        self.loaded_entity_chunks
            .get(coordinates)
            .map(|x| f(x.value()))
    }

    pub fn get_rough_biome(&self, position: &BlockPos) -> &'static Biome {
        self.get_rough_biome_id(position)
            .map_or(&Biome::THE_VOID, |id| {
                Biome::from_id(id).unwrap_or(&Biome::PLAINS)
            })
    }

    pub fn get_rough_biome_id(&self, position: &BlockPos) -> Option<u8> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        let id = self.read_chunk_sync(&chunk_coordinate, |chunk| {
            chunk.section.get_rough_biome_absolute_y(
                relative.x as usize,
                relative.y,
                relative.z as usize,
            )
        });
        id.flatten()
    }

    /// Resolves a block biome using the same quart cells as the chunk sent to the client.
    #[must_use]
    pub fn try_get_biome(&self, position: &BlockPos) -> Option<&'static Biome> {
        let origin = position.chunk_position();
        let chunk = self.read_chunk_sync(&origin, Arc::clone)?;
        let min_y = chunk.section.min_y;
        let max_y = min_y + (chunk.section.count as i32) * 16 - 1;
        let quart = crate::generation::biome::get_biome_blend_unclamped(
            self.biome_zoom_seed,
            position.0.x,
            position.0.y.clamp(min_y, max_y),
            position.0.z,
        );
        let target = Vector2::new(quart.x >> 2, quart.z >> 2);
        if target != origin
            && let Some(neighbor) = self.read_chunk_sync(&target, Arc::clone)
        {
            return Biome::from_id(
                neighbor
                    .section
                    .get_noise_biome_quart(quart.x, quart.y, quart.z)?,
            );
        }

        // CachedChunkBiomeResolver extends the nearest edge for unloaded neighbors.
        let x = origin.x << 2;
        let z = origin.y << 2;
        Biome::from_id(chunk.section.get_noise_biome_quart(
            quart.x.clamp(x, x + 3),
            quart.y,
            quart.z.clamp(z, z + 3),
        )?)
    }

    /// Resolves the biome at `position` using vanilla's Voronoi `BiomeManager.getBiome` zoom,
    /// falling back to `THE_VOID` when unloaded.
    #[must_use]
    pub fn get_biome(&self, position: &BlockPos) -> &'static Biome {
        self.try_get_biome(position).unwrap_or(&Biome::THE_VOID)
    }

    pub fn with_structure_spawn_bounds<R>(
        &self,
        position: &BlockPos,
        f: impl FnOnce(&[crate::chunk::ChunkStructureBounds]) -> R,
    ) -> Option<R> {
        let chunk_pos = position.chunk_position();
        let chunk = self.loaded_chunks.get(&chunk_pos)?.value().clone();
        let world_gen = self.world_gen();
        if let Some(cached) = chunk.structure_spawn_bounds.load().as_ref()
            && cached
                .source
                .as_ref()
                .is_none_or(|source| std::ptr::eq(source.as_ptr(), Arc::as_ptr(&world_gen)))
        {
            return Some(f(&cached.bounds));
        }
        let mut failed = false;
        let bounds = world_gen
            .with_structure_context(|ctx| {
                let lookup = ctx.starts;
                let references = crate::ProtoChunk::structure_references_in_chunk(
                    ctx,
                    chunk.x,
                    chunk.z,
                    chunk.section.min_y,
                    (chunk.section.count * crate::chunk::palette::BlockPalette::SIZE) as u16,
                    |key| {
                        !pumpkin_data::structures::Structure::get(&key)
                            .spawn_overrides
                            .is_empty()
                    },
                );
                failed = lookup.failed();
                crate::chunk::ChunkStructureBounds::from_collectors(
                    chunk.x,
                    chunk.z,
                    references.iter().map(|(k, col)| (*k, col.as_ref())),
                )
            })
            .unwrap_or_else(|| Box::new([]));
        let cached = Arc::new(crate::chunk::StructureSpawnBounds {
            source: Some(Arc::downgrade(&world_gen)),
            bounds,
        });
        if !failed {
            chunk.structure_spawn_bounds.store(Some(cached.clone()));
        }
        Some(f(&cached.bounds))
    }

    pub fn get_entity_chunk_sync(&self, pos: &Vector2<i32>) -> Option<SyncEntityChunk> {
        self.loaded_entity_chunks
            .get(pos)
            .map(|x| x.value().clone())
    }

    /// Records which entity chunks are live when a save starts. Before writing
    /// the records, the save checks that the same chunk and revision are still live.
    #[must_use]
    pub fn snapshot_live_entity_chunks(
        &self,
    ) -> rustc_hash::FxHashMap<Vector2<i32>, (SyncEntityChunk, u64)> {
        self.loaded_entity_chunks
            .iter()
            .filter_map(|entry| {
                let chunk = entry.value();
                let revision = chunk.live_revision()?;
                Some((*entry.key(), (chunk.clone(), revision)))
            })
            .collect()
    }

    pub async fn get_or_fetch_entity_chunk<R, F: Fn(&SyncEntityChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> R {
        if let Some(res) = self.read_entity_chunk_sync(&pos, &f) {
            return res;
        }
        let chunk = self.get_entity_chunk(pos).await;
        f(&chunk)
    }

    pub fn try_get_entity_chunk(
        &self,
        coordinates: Vector2<i32>,
    ) -> Option<dashmap::mapref::one::Ref<'_, Vector2<i32>, Arc<ChunkEntityData>>> {
        self.loaded_entity_chunks.try_get(&coordinates).try_unwrap()
    }

    /// Reserves a range of ordering values for each entity before parallel ticking.
    ///
    /// Entity `i` starts at `first + i * ORDERS_PER_ENTITY`. This preserves
    /// entity list order for scheduled updates even when workers finish in
    /// a different order.
    pub fn reserve_entity_tick_orders(&self, entities: usize) -> u64 {
        self.schedule_tick_counts.fetch_add(
            entities as u64 * order::ORDERS_PER_ENTITY,
            Ordering::Relaxed,
        )
    }

    pub fn schedule_block_tick(
        &self,
        block: &Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        // SAFETY: Existing callers pass blocks from the static registry.
        let block = unsafe { &*std::ptr::from_ref::<Block>(block) };
        self.schedule_block_tick_inner(block, block_pos, delay, priority, false);
    }

    /// Save this tick even when the change that triggered it dirtied only a neighboring chunk.
    pub fn schedule_persistent_block_tick(
        &self,
        block: &'static Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.schedule_block_tick_inner(block, block_pos, delay, priority, true);
    }

    /// Vanilla `subTickOrder`: one counter per level, taken from the ticking entity if any.
    fn next_tick_order(&self) -> i64 {
        let order = order::next_entity_order()
            .unwrap_or_else(|| self.schedule_tick_counts.fetch_add(1, Ordering::Relaxed));
        i64::try_from(order).unwrap_or(i64::MAX)
    }

    fn scheduling_clock(&self) -> i64 {
        CALLBACK_CLOCK
            .try_with(|&(level, now)| std::ptr::eq(level, self).then_some(now))
            .ok()
            .flatten()
            .unwrap_or_else(|| self.tick_clock.load(Ordering::Relaxed))
    }

    fn schedule_block_tick_inner(
        &self,
        block: &'static Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
        persist: bool,
    ) {
        let tick_order = self.next_tick_order();
        let now = self.scheduling_clock();
        let scheduled_tick = ScheduledTick {
            delay: i32::from(delay),
            position: block_pos,
            priority,
            value: block,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .block_ticks
                    .schedule_tick(&scheduled_tick, now, tick_order);
                if persist {
                    chunk.mark_dirty(true);
                }
            })
            .is_some()
        {
            self.track_scheduled_chunk(chunk_pos);
        }
    }

    pub fn schedule_fluid_tick(
        &self,
        fluid: &'static Fluid,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        let tick_order = self.next_tick_order();
        let now = self.scheduling_clock();
        let scheduled_tick = ScheduledTick {
            delay: i32::from(delay),
            position: block_pos,
            priority,
            value: fluid,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .fluid_ticks
                    .schedule_tick(&scheduled_tick, now, tick_order);
                chunk.mark_dirty(true);
            })
            .is_some()
        {
            self.track_scheduled_chunk(chunk_pos);
        }
    }

    pub fn is_block_tick_scheduled(&self, block_pos: &BlockPos, block: &Block) -> bool {
        self.read_chunk_sync(&block_pos.chunk_position(), |chunk| {
            chunk.block_ticks.is_scheduled(*block_pos, block)
        })
        .unwrap_or(false)
    }

    pub fn is_fluid_tick_scheduled(&self, block_pos: &BlockPos, fluid: &Fluid) -> bool {
        self.read_chunk_sync(&block_pos.chunk_position(), |chunk| {
            chunk.fluid_ticks.is_scheduled(*block_pos, fluid)
        })
        .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_config::world::LevelConfig;
    use pumpkin_nbt::compound::NbtCompound;
    use tempfile::TempDir;

    #[test]
    fn chunk_map_growth_between_samples_skips_shrinking() {
        assert!(!should_shrink_chunk_map(3, 4));
        assert!(!should_shrink_chunk_map(4096, 1));
        assert!(should_shrink_chunk_map(4097, 1));
    }

    #[tokio::test]
    async fn unload_hold_defers_every_unload_until_dropped() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(3, -2);
        assert!(!level.unload_gate().defers(pos));
        let outer = level.hold_unloads();
        let inner = level.hold_unloads();
        assert!(level.unloads_held());
        assert!(level.unload_gate().defers(pos));
        drop(inner);
        assert!(level.unload_gate().defers(pos));
        drop(outer);
        assert!(!level.unload_gate().defers(pos));
        level.shutdown().await;
    }

    fn run_ticks(level: &Level, active: &FxHashSet<Vector2<i32>>, speed: i64) -> TickData {
        let mut ticks = TickData::default();
        level.get_tick_data(&mut ticks, active, speed);
        level.collect_fluid_ticks(&mut ticks, active);
        ticks
    }

    #[tokio::test]
    async fn loaded_positions_keep_tick_order_when_the_active_area_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let mut active = Arc::new(
            (0..64)
                .map(|x| Vector2::new(x, 0))
                .collect::<ActiveChunks>(),
        );
        let expected: Vec<_> = active.iter().copied().step_by(7).collect();
        for pos in expected.iter().rev() {
            level
                .loaded_chunks
                .insert(*pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let all = level.loaded_active_chunks(&active);
        assert_eq!(&*all, expected.as_slice());
        assert!(Arc::ptr_eq(&all, &level.loaded_active_chunks(&active)));

        // A delayed turn gets its own selection, even if the number of loaded chunks is unchanged.
        for pos in &expected[1..] {
            Arc::make_mut(&mut active).remove(pos);
        }
        Arc::make_mut(&mut active).index_tick_order();
        assert_eq!(&*level.loaded_active_chunks(&active), &expected[..1]);
        assert_eq!(&*all, expected.as_slice());
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn region_tick_bridge_drains_due_work_once_through_region_owners() {
        let folder = TempDir::new().unwrap();
        let config = LevelConfig {
            region_tick_scheduler: true,
            ..LevelConfig::default()
        };
        let level = Level::from_root_folder(
            &config,
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let active: FxHashSet<_> = [Vector2::new(-33, 0), Vector2::new(32, 0)]
            .into_iter()
            .collect();
        for pos in &active {
            level
                .loaded_chunks
                .insert(*pos, ChunkData::empty_sync(pos.x, pos.y));
            set_entities_live(&level, *pos, true);
            level.schedule_block_tick(
                &Block::STONE,
                BlockPos::new(pos.x * 16, 0, pos.y * 16),
                0,
                TickPriority::Normal,
            );
        }
        let first = run_ticks(&level, &active, 0);
        assert_eq!(first.block_ticks.len(), 2);
        assert_eq!(
            level.region_tick_scheduler.as_ref().unwrap().region_count(),
            2
        );
        assert!(run_ticks(&level, &active, 0).block_ticks.is_empty());

        level.schedule_block_tick(
            &Block::STONE,
            BlockPos::new(512, 0, 0),
            0,
            TickPriority::Normal,
        );
        let fallback = run_ticks(&level, &active, i64::MAX);
        assert_eq!(fallback.block_ticks.len(), 1);
        assert!(run_ticks(&level, &active, 0).block_ticks.is_empty());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn cancelled_ticks_do_not_overwrite_a_regenerated_chunks_queue() {
        let folder = TempDir::new().unwrap();
        let block = BlockPos::new(1, 64, 1);
        let pos = block.chunk_position();
        let level = tick_test_level(&folder, &[pos]);
        let active = Arc::new(std::iter::once(pos).collect());
        level.schedule_block_tick(&Block::REPEATER, block, 0, TickPriority::High);
        let ticks =
            level.collect_chunk_ticks(&active, 0, &crate::region::DeferredRegions::default());
        assert_eq!(ticks.block_ticks.len(), 1);

        let replacement = ChunkData::empty_sync(pos.x, pos.y);
        level.insert_loaded_chunk(pos, replacement.clone());
        level.schedule_block_tick(&Block::REPEATER, block, 20, TickPriority::Low);
        drop(ticks);
        assert_eq!(replacement.block_ticks.to_vec()[0].delay, 20);
        assert!(!level.unload_gate().defers(pos));
        level.shutdown().await;
    }

    #[tokio::test]
    async fn only_unstarted_updates_return_to_the_queue_after_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        for regional in [true, false] {
            let folder = TempDir::new()?;
            let config = LevelConfig {
                region_tick_scheduler: regional,
                ..LevelConfig::default()
            };
            let level = Level::from_root_folder(
                &config,
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD,
            )?;
            let first = BlockPos::new(0, 64, 0);
            let next = BlockPos::new(1, 64, 0);
            let pos = first.chunk_position();
            level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
            set_entities_live(&level, pos, true);
            level.schedule_block_tick(&Block::REPEATER, first, 0, TickPriority::High);
            level.schedule_block_tick(&Block::REPEATER, next, 0, TickPriority::Normal);
            level.schedule_fluid_tick(&Fluid::WATER, next, 0, TickPriority::Low);
            let active = Arc::new(std::iter::once(pos).collect::<ActiveChunks>());
            let ticks =
                level.collect_chunk_ticks(&active, 0, &crate::region::DeferredRegions::default());
            let first_claim = ticks.block_claim(0).ok_or("no block claim")?;
            let fluids =
                level.collect_chunk_fluids(&active, &crate::region::DeferredRegions::default());
            assert!(fluids.block_claim(0).is_none());
            assert!(fluids.fluid_claim(1).is_none());
            let pending = fluids.fluid_claim(0).ok_or("no fluid claim")?;
            drop(fluids);
            level.schedule_block_tick(&Block::REPEATER, next, 20, TickPriority::Low);
            level.schedule_fluid_tick(&Fluid::WATER, next, 30, TickPriority::High);
            assert!(first_claim.start());
            assert!(!first_claim.start());
            drop(first_claim);
            drop(ticks);
            assert!(level.tick_reservations.lock().unwrap().contains_key(&pos));
            drop(pending);
            assert!(!level.tick_reservations.lock().unwrap().contains_key(&pos));
            let retry = run_ticks(&level, &active.iter().copied().collect(), 0);
            assert_eq!(retry.block_ticks.len(), 1);
            assert_eq!(retry.block_ticks[0].position, next);
            assert_eq!(retry.block_ticks[0].priority, TickPriority::Normal);
            assert_eq!(retry.fluid_ticks.len(), 1);
            assert_eq!(retry.fluid_ticks[0].priority, TickPriority::Low);
            let empty = run_ticks(&level, &active.iter().copied().collect(), 0);
            assert!(empty.block_ticks.is_empty() && empty.fluid_ticks.is_empty());
            level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_updates_pin_the_chunk_until_delivery_and_survive_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let config = LevelConfig {
            region_tick_scheduler: true,
            ..LevelConfig::default()
        };
        let level =
            Level::from_root_folder(&config, folder.path().into(), 0, Dimension::OVERWORLD)?;
        let pos = BlockPos::new(8, 64, 8);
        let chunk = pos.chunk_position();
        let saved = ChunkData::empty_sync(chunk.x, chunk.y);
        saved.light_populated.store(true, Ordering::Relaxed);
        saved.mark_dirty(true);
        level.write_chunks(vec![(chunk, saved)]).await;
        level.chunk_saver.flush_all().await;

        let limit = Duration::from_secs(10);
        let ticket = timeout(limit, level.retain_chunk(chunk))
            .await?
            .ok_or("missing chunk")?;
        set_entities_live(&level, chunk, true);
        level.schedule_block_tick(&Block::REPEATER, pos, 0, TickPriority::Normal);
        level.schedule_fluid_tick(&Fluid::WATER, pos, 0, TickPriority::Low);
        let active = Arc::new(std::iter::once(chunk).collect::<ActiveChunks>());
        let ticks =
            level.collect_chunk_ticks(&active, 0, &crate::region::DeferredRegions::default());
        let fluids =
            level.collect_chunk_fluids(&active, &crate::region::DeferredRegions::default());
        let pending = fluids.fluid_claim(0).ok_or("missing fluid claim")?;
        drop(fluids);
        drop(ticks);
        drop(ticket);

        // The scheduler checks unload requests before applying ticket changes.
        // Wait for one pass to remove the ticket and another to finish the unload attempt.
        timeout(limit, async {
            for _ in 0..3 {
                level.should_unload.store(true, Ordering::Relaxed);
                level.level_channel.notify();
                while level.should_unload.load(Ordering::Relaxed) {
                    tokio::task::yield_now().await;
                }
            }
        })
        .await?;
        assert!(level.is_chunk_loaded(&chunk));
        drop(pending);
        timeout(limit, async {
            while level.is_chunk_loaded(&chunk) {
                level.should_unload.store(true, Ordering::Relaxed);
                level.level_channel.notify();
                tokio::task::yield_now().await;
            }
        })
        .await?;

        // Publication must rebuild the scheduled marker from the persisted queues.
        level.lock_scheduled_chunks().remove(&chunk);
        let ticket = timeout(limit, level.retain_chunk(chunk))
            .await?
            .ok_or("missing reload")?;
        set_entities_live(&level, chunk, true);
        let retry = run_ticks(&level, &active.iter().copied().collect(), 0);
        assert_eq!(retry.block_ticks.len(), 1);
        assert_eq!(retry.fluid_ticks.len(), 1);
        let empty = run_ticks(&level, &active.iter().copied().collect(), 0);
        assert!(empty.block_ticks.is_empty() && empty.fluid_ticks.is_empty());
        drop(ticket);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_busy_sampler_preserves_scheduled_and_random_work()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::chunk::{
            ChunkSections,
            palette::{BiomePalette, BlockPalette},
        };
        let folder = TempDir::new()?;
        let config = LevelConfig {
            region_tick_scheduler: true,
            ..LevelConfig::default()
        };
        let level = Level::from_root_folder(
            &config,
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let active = (0..32768)
            .map(|x| Vector2::new(x, 0))
            .collect::<FxHashSet<_>>();
        let mut chunk = ChunkData::empty(0, 0);
        chunk.section = ChunkSections::from_palettes(
            vec![BlockPalette::Homogeneous(
                Block::GRASS_BLOCK.default_state.id,
            )]
            .into_boxed_slice(),
            vec![BiomePalette::default()].into_boxed_slice(),
            0,
        );
        level
            .loaded_chunks
            .insert(Vector2::new(0, 0), Arc::new(chunk));
        let pos = BlockPos::new(0, 0, 0);
        set_entities_live(&level, pos.chunk_position(), true);
        level.schedule_block_tick(&Block::STONE, pos, 0, TickPriority::High);
        level.schedule_fluid_tick(&Fluid::WATER, pos, 0, TickPriority::Low);
        let ticks = level
            .region_tick_scheduler
            .as_ref()
            .ok_or("no scheduler")?
            .run_serial(|| run_ticks(&level, &active, 200_000))
            .ok_or("scheduler busy")?;
        assert_eq!(ticks.block_ticks.len(), 1);
        assert_eq!(ticks.fluid_ticks.len(), 1);
        assert_eq!(ticks.random_ticks.len(), 200_000);
        let overflow = run_ticks(&level, &active, i64::MAX);
        assert_eq!(
            overflow.random_ticks.len() as i64,
            RegionTickScheduler::serial_sample_speed(1, i64::MAX)
        );
        assert!(overflow.block_ticks.is_empty() && overflow.fluid_ticks.is_empty());
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_cancels_entity_chunk_delivery_to_a_full_channel()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let chunks = (0..=i32::try_from(ENTITY_CHUNK_CHANNEL_CAPACITY)?)
            .map(|x| Vector2::new(x, 0))
            .collect();
        let receiver = level.receive_entity_chunks(chunks);
        // Leave the receiver open, just as a player waiting for terrain would.
        timeout(Duration::from_secs(5), async {
            while level.loaded_entity_chunks.len() <= receiver.max_capacity()
                || receiver.capacity() != 0
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(receiver.capacity(), 0);
        timeout(Duration::from_secs(5), level.shutdown()).await?;
        Ok(())
    }

    #[tokio::test]
    async fn cached_entity_chunks_are_delivered_even_when_the_channel_fills()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let chunks: Vec<_> = (0..=i32::try_from(ENTITY_CHUNK_CHANNEL_CAPACITY)?)
            .map(|x| Vector2::new(x, 0))
            .collect();
        for &pos in &chunks {
            level.spawn_entity_generation(pos);
        }
        let mut receiver = level.receive_entity_chunks(chunks.clone());
        for pos in chunks {
            let (chunk, first_load) = receiver.recv().await.ok_or("Missing cached entity chunk")?;
            let chunk = chunk.upgrade().ok_or("Entity chunk was evicted")?;
            assert_eq!((chunk.x, chunk.z), (pos.x, pos.y));
            assert!(!first_load);
        }
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn delayed_entity_read_keeps_newer_boat_cargo_after_eviction() {
        use pumpkin_nbt::tag::NbtTag;
        let boat = |item: &str| {
            let mut cargo = NbtCompound::new();
            cargo.put_string("id", item.into());
            cargo.put_int("count", 1);
            cargo.put_byte("Slot", 0);
            let mut record = NbtCompound::new();
            record.put_string("id", "minecraft:oak_chest_boat".into());
            record.put_list("Items", vec![NbtTag::Compound(cargo)]);
            record
        };
        let pos = Vector2::new(0, 0);
        let mut stale = Vec::new();
        for (bulk, missing) in [(true, false), (true, true), (false, false), (false, true)] {
            let folder = TempDir::new().unwrap();
            let open = || {
                Level::from_root_folder(
                    &LevelConfig::default(),
                    folder.path().to_path_buf(),
                    0,
                    Dimension::OVERWORLD,
                )
                .unwrap()
            };
            let level = open();
            if !missing {
                level
                    .checkpoint_vehicle(pos, |records| records.push(boat("minecraft:diamond")))
                    .await
                    .unwrap();
            }
            let (paused, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            *level.before_entity_publication.lock().unwrap() = Some((paused, resume));
            let reader = level.clone();
            let delayed = tokio::spawn(async move {
                if bulk {
                    reader
                        .receive_entity_chunks(vec![pos])
                        .recv()
                        .await
                        .unwrap()
                        .0
                        .upgrade()
                        .unwrap()
                } else {
                    reader.load_entity_chunk(pos).await.unwrap()
                }
            });
            ready.await.unwrap();
            let newer = level.load_entity_chunk(pos).await.unwrap();
            let expected = vec![boat("minecraft:emerald")];
            *newer.data.lock().unwrap() = expected.clone();
            newer.mark_dirty(true);
            level.clean_entity_chunks([pos]);
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while level.get_entity_chunk_sync(&pos).is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            release.send(()).unwrap();
            let loaded = delayed.await.unwrap();
            let current = *loaded.data.lock().unwrap() == expected;
            loaded.mark_dirty(true);
            level.sync_entity_snapshots(&[]).await.unwrap();
            level.shutdown().await;
            let reopened = open();
            let saved = reopened.load_entity_chunk(pos).await.unwrap();
            if !current || *saved.data.lock().unwrap() != expected {
                stale.push((bulk, missing));
            }
            reopened.shutdown().await;
        }
        assert!(stale.is_empty(), "stale (bulk, missing) reads: {stale:?}");
    }

    #[tokio::test]
    async fn checkpoint_retries_staged_vehicle_with_dirty_cached_records() {
        let chunk = ChunkConfig::Anvil(pumpkin_config::chunk::AnvilChunkConfig::default());
        let folder = TempDir::new().unwrap();
        let config = LevelConfig {
            chunk,
            ..LevelConfig::default()
        };
        let open = || {
            Level::from_root_folder(
                &config,
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD,
            )
            .unwrap()
        };
        let level = open();
        let pos = Vector2::new(0, 0);
        let cached = level.get_entity_chunk(pos).await;
        let mut other = NbtCompound::new();
        other.put_string("id", "example:unknown".into());
        cached.data.lock().unwrap().push(other.clone());
        cached.mark_dirty(true);
        let mut vehicle = NbtCompound::new();
        vehicle.put_string("id", "minecraft:oak_boat".into());
        // Block file creation only after the region is open.
        let blocker = level.level_folder.entities_folder.join("r.0.0.mca");
        std::fs::create_dir_all(&blocker).unwrap();
        let merged = std::cell::Cell::new(false);
        assert!(
            level
                .checkpoint_vehicle(pos, |records| {
                    merged.set(true);
                    records.push(vehicle.clone());
                })
                .await
                .is_err()
        );
        assert!(merged.get());
        std::fs::remove_dir(blocker).unwrap();
        level.sync_entity_snapshots(&[pos]).await.unwrap();
        let reopened = open();
        assert_eq!(
            *reopened.get_entity_chunk(pos).await.data.lock().unwrap(),
            vec![other, vehicle]
        );
        reopened.shutdown().await;
        level.shutdown().await;
    }

    #[tokio::test]
    async fn retry_uncached_vehicle_checkpoint_with_and_without_dirty_chunks() {
        let folder = TempDir::new().unwrap();
        let config = LevelConfig {
            chunk: ChunkConfig::Linear,
            ..LevelConfig::default()
        };
        let open = || {
            Level::from_root_folder(
                &config,
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD,
            )
            .unwrap()
        };
        let level = open();
        for region in 0..3 {
            let pos = Vector2::new(region * 32, 0);
            if region == 2 {
                level.get_entity_chunk(pos).await.mark_dirty(true);
            }
            let blocker = level
                .level_folder
                .entities_folder
                .join(format!("r.{region}.0.tmp"));
            std::fs::create_dir_all(&blocker).unwrap();
            let mut vehicle = NbtCompound::new();
            vehicle.put_string("id", "minecraft:oak_boat".into());
            assert!(
                level
                    .checkpoint_vehicle(pos, |records| records.push(vehicle.clone()))
                    .await
                    .is_err()
            );
            assert_eq!(level.loaded_entity_chunks.contains_key(&pos), region == 2);
            if region == 1 {
                level
                    .get_entity_chunk(Vector2::new(96, 0))
                    .await
                    .mark_dirty(true);
            }
            assert!(level.sync_entity_snapshots(&[pos]).await.is_err());
            std::fs::remove_dir(blocker).unwrap();
            level.sync_entity_snapshots(&[pos]).await.unwrap();
            let reopened = open();
            assert_eq!(
                *reopened.get_entity_chunk(pos).await.data.lock().unwrap(),
                vec![vehicle]
            );
            reopened.shutdown().await;
        }
        level.shutdown().await;
    }

    #[tokio::test]
    async fn vehicle_checkpoint_preserves_unknown_entities_and_delayed_cleanup() {
        let folder = TempDir::new().unwrap();
        let open = || {
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD,
            )
            .unwrap()
        };
        let level = open();
        let pos = Vector2::new(0, 0);
        let chunk = level.get_entity_chunk(pos).await;
        let mut unknown = NbtCompound::new();
        unknown.put_string("id", "example:unknown".into());
        unknown.put_list(
            "Passengers",
            vec![pumpkin_nbt::tag::NbtTag::Compound(unknown.clone())],
        );
        chunk.data.lock().unwrap().push(unknown.clone());
        chunk.mark_dirty(true);
        level.sync_entity_snapshots(&[]).await.unwrap();
        let mut vehicle = NbtCompound::new();
        vehicle.put_string("id", "minecraft:oak_boat".into());
        level
            .checkpoint_vehicle(pos, |records| records.push(vehicle.clone()))
            .await
            .unwrap();
        chunk.mark_dirty(true);
        level.write_entity_chunks(vec![(pos, chunk.clone())]).await;
        let reopened = open();
        let expected = vec![unknown, vehicle];
        assert_eq!(
            *reopened.get_entity_chunk(pos).await.data.lock().unwrap(),
            expected
        );
        // An incomplete live capture must never flush the empty activated cache.
        chunk.live.store(true, std::sync::atomic::Ordering::Release);
        chunk.data.lock().unwrap().clear();
        chunk.mark_dirty(true);
        level.shutdown().await;
        let again = open();
        assert_eq!(
            *again.get_entity_chunk(pos).await.data.lock().unwrap(),
            expected
        );
        again.shutdown().await;
        reopened.shutdown().await;
    }

    #[tokio::test]
    async fn cleaning_entity_chunk_keeps_it_cached_until_saved() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);
        level.spawn_entity_generation(pos);
        let chunk = level.get_entity_chunk(pos).await;
        chunk.data.lock().unwrap().push(NbtCompound::new());
        chunk.mark_dirty(true);

        level.clean_entity_chunks([pos]);
        let cached = level.get_entity_chunk_sync(&pos).unwrap();
        assert!(Arc::ptr_eq(&chunk, &cached));

        level.shutdown().await;
        let reopened = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let saved = reopened.get_entity_chunk(pos).await;
        assert_eq!(saved.data.lock().unwrap().len(), 1);
        reopened.shutdown().await;
    }

    async fn save_partial_terrain(level: &Level, pos: Vector2<i32>) {
        let snapshot = level.world_gen_snapshot();
        let mut chunk = ChunkData::empty(pos.x, pos.y);
        chunk.status = pumpkin_data::chunk::ChunkStatus::Terrain;
        chunk
            .preserved_tags
            .get_mut()
            .unwrap()
            .put_uuid(crate::ProtoChunk::GENERATOR_ID, snapshot.id);
        chunk.mark_dirty(true);
        level.coordinator.replace_partial(None, Some(snapshot));
        level.write_chunks(vec![(pos, Arc::new(chunk))]).await;
    }

    #[tokio::test]
    async fn deleting_partial_terrain_releases_its_generator() {
        let folder = TempDir::new().unwrap();
        let level = tick_test_level(&folder, &[]);
        let pos = Vector2::new(0, 0);
        save_partial_terrain(&level, pos).await;
        level.chunk_saver.flush_all().await;
        assert_eq!(
            level.saved_generator_at(pos).await,
            Some(level.world_gen_snapshot().id)
        );
        assert!(level.delete_chunk(pos).await);
        assert!(!level.coordinator.has_saved_generators());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn failed_terrain_deletion_keeps_the_pending_generator() {
        use crate::chunk::{format::pump::PumpFile, io::RegionFile};

        let folder = TempDir::new().unwrap();
        let level = tick_test_level(&folder, &[]);
        let pos = Vector2::new(0, 0);
        let path = level
            .level_folder
            .region_folder
            .join(PumpFile::file_name(pos));
        std::fs::create_dir(&path).unwrap();
        save_partial_terrain(&level, pos).await;
        assert_eq!(
            level.saved_generator_at(pos).await,
            Some(level.world_gen_snapshot().id)
        );
        assert!(!level.delete_chunk(pos).await);
        assert!(level.coordinator.has_saved_generators());

        std::fs::remove_dir(&path).unwrap();
        assert!(level.delete_chunk(pos).await);
        assert!(!level.coordinator.has_saved_generators());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn saved_ticks_run_after_the_chunk_loads() {
        use crate::chunk::format::anvil::SingleChunkDataSerializer;
        use crate::tick::{ScheduledTick, TickPriority};

        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);
        let saved = ChunkData::empty_sync(0, 0);
        saved.block_ticks.schedule_tick(
            &ScheduledTick {
                delay: 2,
                priority: TickPriority::Normal,
                position: BlockPos::new(1, 64, 1),
                value: &Block::OBSERVER,
            },
            0,
            0,
        );
        let loaded = ChunkData::from_bytes(&saved.to_pump_bytes().unwrap(), pos).unwrap();
        level.loaded_chunks.insert(pos, Arc::new(loaded));
        level
            .loaded_chunk_changes
            .push(LoadedChunkChange::Loaded(pos));
        level.loaded_chunk_changes().for_each(drop);
        set_entities_live(&level, pos, true);

        let active = std::iter::once(pos).collect();
        let mut ticks = TickData::default();
        let mut due = Vec::new();
        for _ in 0..3 {
            tick_level(&level, &mut ticks, &active);
            due.push(ticks.block_ticks.len());
        }
        // Loaded between ticks at 0, so the tick runs after its delay, at 2.
        assert_eq!(due, [0, 1, 0]);
        level.shutdown().await;
    }

    /// One level tick as `World::tick_chunks` drives it.
    fn tick_level(level: &Level, ticks: &mut TickData, active: &FxHashSet<Vector2<i32>>) {
        level.get_tick_data(ticks, active, 0);
        level.collect_fluid_ticks(ticks, active);
    }

    fn tick_test_level(folder: &TempDir, chunks: &[Vector2<i32>]) -> Arc<Level> {
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        for &pos in chunks {
            level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
            set_entities_live(&level, pos, true);
        }
        level
    }

    fn set_entities_live(level: &Level, pos: Vector2<i32>, live: bool) {
        let chunk = level.empty_entity_chunk(pos);
        chunk.live.store(live, Ordering::Release);
        level.queue_entity_tick_update(pos);
    }

    #[tokio::test]
    async fn tick_limit_keeps_overflow_scheduled_across_chunks() {
        use crate::tick::TickPriority;
        let folder = TempDir::new().unwrap();
        let chunks = [Vector2::new(0, 0), Vector2::new(1, 0)];
        let level = tick_test_level(&folder, &chunks);
        let active = chunks.into_iter().collect();
        let mut ticks = TickData::default();
        for i in 0..65_536 {
            let pos = BlockPos::new(i % 16, i / 256, (i / 16) % 16);
            level.schedule_block_tick(&Block::OBSERVER, pos, 1, TickPriority::Normal);
        }
        let last = BlockPos::new(15, 255, 15);
        let urgent = BlockPos::new(16, 64, 0);
        level.schedule_block_tick(&Block::OBSERVER, urgent, 1, TickPriority::High);
        level.schedule_fluid_tick(&Fluid::WATER, urgent, 1, TickPriority::Normal);
        tick_level(&level, &mut ticks, &active);
        assert_eq!(ticks.block_ticks.len(), 65_536);
        assert_eq!(ticks.fluid_ticks.len(), 1);
        assert_eq!(ticks.block_ticks[0].position, urgent);
        assert!(level.is_block_tick_scheduled(&last, &Block::OBSERVER));
        level.schedule_block_tick(&Block::OBSERVER, last, 1, TickPriority::Normal);
        tick_level(&level, &mut ticks, &active);
        assert_eq!(ticks.block_ticks.len(), 1);
        assert_eq!(ticks.block_ticks[0].position, last);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn ticks_wait_in_a_chunk_that_does_not_tick() {
        use crate::tick::TickPriority;
        // Vanilla `LevelTicks.tickCheck`: the tick stays queued and runs overdue later.
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        level.schedule_block_tick(
            &Block::OBSERVER,
            BlockPos::new(1, 64, 1),
            1,
            TickPriority::Normal,
        );

        let mut ticks = TickData::default();
        for _ in 0..3 {
            tick_level(&level, &mut ticks, &FxHashSet::default());
            assert!(ticks.block_ticks.is_empty());
        }
        tick_level(&level, &mut ticks, &std::iter::once(pos).collect());
        assert_eq!(ticks.block_ticks.len(), 1);
        assert!(!level.lock_scheduled_chunks().contains(&pos));
        level.shutdown().await;
    }

    /// A chunk holding one saved observer tick with delay 2, loaded between ticks.
    fn load_chunk_with_saved_tick(level: &Level, pos: Vector2<i32>) {
        use crate::chunk::format::anvil::SingleChunkDataSerializer;
        use crate::tick::{ScheduledTick, TickPriority};
        let saved = ChunkData::empty_sync(pos.x, pos.y);
        saved.block_ticks.schedule_tick(
            &ScheduledTick {
                delay: 2,
                priority: TickPriority::Normal,
                position: BlockPos::new(pos.x * 16 + 1, 64, pos.y * 16 + 1),
                value: &Block::OBSERVER,
            },
            0,
            0,
        );
        let loaded = ChunkData::from_bytes(&saved.to_pump_bytes().unwrap(), pos).unwrap();
        level.loaded_chunks.insert(pos, Arc::new(loaded));
        level
            .loaded_chunk_changes
            .push(LoadedChunkChange::Loaded(pos));
        level.loaded_chunk_changes().for_each(drop);
    }

    /// Ticks until the chunk's saved tick runs, returning how many level ticks that took.
    fn ticks_until_due(level: &Level, active: &FxHashSet<Vector2<i32>>) -> usize {
        let mut ticks = TickData::default();
        (1..=10)
            .find(|_| {
                tick_level(level, &mut ticks, active);
                !ticks.block_ticks.is_empty()
            })
            .expect("the saved tick runs")
    }

    #[tokio::test]
    async fn only_counting_down_saved_ticks_dirty_an_out_of_range_chunk() {
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[]);
        load_chunk_with_saved_tick(&level, pos);
        let chunk = level.loaded_chunks.get(&pos).unwrap().value().clone();
        let mut ticks = TickData::default();
        chunk.mark_dirty(false);
        tick_level(&level, &mut ticks, &FxHashSet::default());
        assert!(!chunk.is_dirty());
        assert_eq!(chunk.block_ticks.to_vec()[0].delay, 2);

        tick_level(&level, &mut ticks, &std::iter::once(pos).collect());
        assert!(chunk.is_dirty());
        assert_eq!(chunk.block_ticks.to_vec()[0].delay, 1);

        chunk.mark_dirty(false);
        tick_level(&level, &mut ticks, &FxHashSet::default());
        assert!(chunk.is_dirty());
        assert_eq!(chunk.block_ticks.to_vec()[0].delay, 0);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn ticks_run_one_chunk_beyond_the_entity_ticking_range() {
        // Vanilla `inBlockTickingRange`: block ticking reaches one chunk further than entities.
        let folder = TempDir::new().unwrap();
        // (1, 1) is in the ring, (2, 0) beyond it.
        let level = tick_test_level(&folder, &[]);
        for pos in [Vector2::new(1, 1), Vector2::new(2, 0)] {
            load_chunk_with_saved_tick(&level, pos);
            set_entities_live(&level, pos, true);
        }
        let active: FxHashSet<_> = std::iter::once(Vector2::new(0, 0)).collect();
        assert_eq!(ticks_until_due(&level, &active), 2);
        let mut ticks = TickData::default();
        for _ in 0..5 {
            tick_level(&level, &mut ticks, &active);
            assert!(ticks.block_ticks.is_empty());
        }
        level.shutdown().await;
    }

    #[tokio::test]
    async fn saved_ticks_count_down_while_entities_load() {
        // Vanilla unpacks saved ticks when the chunk starts block ticking, but `tickCheck` runs
        // them only once the chunk's entities are loaded: the wait counts as delay.
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[]);
        load_chunk_with_saved_tick(&level, pos);
        set_entities_live(&level, pos, false);
        let active: FxHashSet<_> = std::iter::once(pos).collect();
        let mut ticks = TickData::default();
        for _ in 0..5 {
            tick_level(&level, &mut ticks, &active);
            assert!(ticks.block_ticks.is_empty());
        }
        set_entities_live(&level, pos, true);
        assert_eq!(ticks_until_due(&level, &active), 1);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn late_batches_share_the_levels_block_tick_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
        let level = tick_test_level(&folder, &chunks);
        level.maintain_regions_for(chunks).await?;
        let route = level
            .regions()
            .region_at(chunks[1])
            .ok_or("missing route")?;
        let mut ready = crate::region::DeferredRegions::default();
        let late = level
            .regions()
            .defer_regions(&mut ready, &std::iter::once(route).collect());
        let active = Arc::new(chunks.into_iter().collect::<ActiveChunks>());
        for chunk in chunks {
            let pos = BlockPos::new(chunk.x * 16, 64, 0);
            level.schedule_block_tick(&Block::REPEATER, pos, 1, TickPriority::Normal);
        }
        let tick = level.begin_regional_chunk_tick();
        tick.remaining_blocks.store(1, Ordering::Relaxed);
        let batch = level.collect_regional_chunk_ticks(&active, 0, &ready, tick.clone());
        assert!(batch.block_claim(0).ok_or("missing block")?.start());
        drop(batch);
        let batch = level.collect_regional_chunk_ticks(&active, 0, &late, tick);
        assert!(batch.block_ticks.is_empty());
        let next = level.begin_regional_chunk_tick();
        let due = level.collect_regional_chunk_ticks(&active, 0, &late, next);
        assert_eq!(due.block_ticks.len(), 1);
        assert_eq!(due.block_ticks[0].position.chunk_position(), chunks[1]);
        assert!(due.block_claim(0).ok_or("missing late block")?.start());
        drop(due);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn late_collections_do_not_advance_the_level_clock()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let chunk = Vector2::new(0, 0);
        let pos = BlockPos::new(1, 64, 1);
        let level = tick_test_level(&folder, &[chunk]);
        level.maintain_regions_for([chunk]).await?;
        let route = level.regions().region_at(chunk).ok_or("missing route")?;
        let mut skipped = crate::region::DeferredRegions::default();
        let late = level
            .regions()
            .defer_regions(&mut skipped, &std::iter::once(route).collect());
        let active = Arc::new(std::iter::once(chunk).collect::<ActiveChunks>());
        level.schedule_block_tick(&Block::REPEATER, pos, 2, TickPriority::Normal);
        level.schedule_fluid_tick(&Fluid::WATER, pos, 2, TickPriority::Normal);
        let first = level.begin_regional_chunk_tick();
        let second = level.begin_regional_chunk_tick();
        for selection in [&skipped, &late] {
            let ticks = level.collect_regional_chunk_ticks(&active, 0, selection, first.clone());
            assert!(ticks.fluid_ticks.is_empty());
            assert!(ticks.block_ticks.is_empty());
        }
        let due = level.collect_regional_chunk_ticks(&active, 0, &late, second);
        assert_eq!(due.block_ticks.len(), 1);
        assert!(due.block_claim(0).ok_or("missing block claim")?.start());
        drop(due);
        level.shutdown().await;
        Ok(())
    }

    async fn check_late_fluid_phase(
        entities_ready: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let level = Level::from_root_folder(
            &LevelConfig {
                region_tick_scheduler: true,
                ..LevelConfig::default()
            },
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let first = BlockPos::new(1, 64, 1);
        let next = BlockPos::new(17, 64, 1);
        let chunks = [first, next].map(|pos| pos.chunk_position());
        for pos in chunks {
            level.insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
            set_entities_live(&level, pos, pos == first.chunk_position() || entities_ready);
        }
        level.maintain_regions_for(chunks).await?;
        let active = Arc::new(chunks.into_iter().collect::<ActiveChunks>());
        let deferred = crate::region::DeferredRegions::default();
        level.schedule_block_tick(&Block::REPEATER, first, 1, TickPriority::Normal);
        let delay = if entities_ready { 2 } else { 1 };
        level.schedule_block_tick(&Block::OBSERVER, next, delay, TickPriority::Normal);
        level.schedule_fluid_tick(&Fluid::WATER, next, delay, TickPriority::Normal);

        level.begin_regional_chunk_tick();
        let blocks =
            level.collect_regional_chunk_ticks(&active, 0, &deferred, level.tick_snapshot());
        assert_eq!(blocks.block_ticks.len(), 1);
        assert!(blocks.block_claim(0).unwrap().start());
        let (_, phase) = blocks.fluid_regions().next().unwrap();
        if !entities_ready {
            set_entities_live(&level, next.chunk_position(), true);
        }
        level.begin_regional_chunk_tick();
        // Only the late block callback can still schedule work for the first turn.
        phase.run_callbacks(&level, || {
            level.schedule_fluid_tick(&Fluid::WATER, first, 0, TickPriority::Normal);
        });
        let future = first.add(1, 0, 0);
        level.schedule_fluid_tick(&Fluid::WATER, future, 3, TickPriority::Normal);
        let late = level.collect_region_fluids(&phase, first.chunk_position());
        assert_eq!(late.fluid_ticks.len(), 1);
        assert_eq!(late.fluid_ticks[0].position, first);
        assert!(late.fluid_claim(0).unwrap().start());
        drop(late);
        assert!(level.is_fluid_tick_scheduled(&next, &Fluid::WATER));
        let saved = level
            .read_chunk_sync(&first.chunk_position(), |chunk| chunk.fluid_ticks.to_vec())
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].position, future);
        assert_eq!(saved[0].delay, 3);
        drop(blocks);

        let blocks =
            level.collect_regional_chunk_ticks(&active, 0, &deferred, level.tick_snapshot());
        assert_eq!(blocks.block_ticks.len(), 1);
        assert_eq!(blocks.block_ticks[0].position, next);
        assert!(blocks.block_claim(0).unwrap().start());
        let (_, phase) = blocks.fluid_regions().next().unwrap();
        let fluids = level.collect_region_fluids(&phase, next.chunk_position());
        assert_eq!(fluids.fluid_ticks.len(), 1);
        assert_eq!(fluids.fluid_ticks[0].position, next);
        assert!(fluids.fluid_claim(0).unwrap().start());
        drop(fluids);
        drop(blocks);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn late_fluids_keep_the_block_phase_clock() -> Result<(), Box<dyn std::error::Error>> {
        check_late_fluid_phase(true).await
    }

    #[tokio::test]
    async fn late_fluids_wait_for_the_turn_that_loads_entities()
    -> Result<(), Box<dyn std::error::Error>> {
        check_late_fluid_phase(false).await
    }

    #[tokio::test]
    async fn regional_fluids_wait_for_their_blocks_and_share_the_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let config = LevelConfig {
            region_tick_scheduler: true,
            ..LevelConfig::default()
        };
        let level = Level::from_root_folder(
            &config,
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let near = BlockPos::new(1, 64, 1);
        let fresh = BlockPos::new(17, 64, 1);
        let far = BlockPos::new(1024, 64, 1);
        let overflow = BlockPos::new(1025, 64, 1);
        let chunks = [near, fresh, far].map(|pos| pos.chunk_position());
        for pos in chunks {
            level.insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
            set_entities_live(&level, pos, true);
        }
        level.maintain_regions_for(chunks).await?;
        let active = Arc::new(chunks.into_iter().collect::<ActiveChunks>());
        level.schedule_block_tick(&Block::REPEATER, near, 0, TickPriority::Normal);
        for pos in [far, overflow] {
            level.schedule_fluid_tick(&Fluid::WATER, pos, 0, TickPriority::Normal);
        }
        let blocks =
            level.collect_chunk_ticks(&active, 0, &crate::region::DeferredRegions::default());
        assert!(blocks.fluid_ticks.is_empty());
        let mut regions = blocks.fluid_regions();
        let (first, phase) = regions.next().ok_or("missing block region")?;
        let (second, _) = regions.next().ok_or("missing fluid-only region")?;
        assert_eq!(
            (first, second),
            (near.chunk_position(), far.chunk_position())
        );
        assert!(blocks.block_claim(0).ok_or("missing block claim")?.start());
        level.schedule_fluid_tick(&Fluid::WATER, fresh, 0, TickPriority::Normal);
        // A merge must not let the first batch drain the second batch's fluids.
        let bridge = Vector2::new(crate::region::REGION_CHUNKS, 0);
        level.insert_loaded_chunk(bridge, ChunkData::empty_sync(bridge.x, bridge.y));
        level.maintain_regions_for([bridge]).await?;
        assert_eq!(
            level.regions.region_at(first),
            level.regions.region_at(second)
        );
        phase.snapshot.remaining_fluids.store(2, Ordering::Relaxed);
        for (region, expected) in [(first, fresh), (second, far)] {
            let data = level.collect_region_fluids(&phase, region);
            assert_eq!(data.fluid_ticks.len(), 1);
            assert_eq!(data.fluid_ticks[0].position, expected);
            assert!(data.fluid_claim(0).ok_or("missing fluid claim")?.start());
        }
        assert!(level.is_fluid_tick_scheduled(&overflow, &Fluid::WATER));
        drop(regions);
        drop(blocks);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn fluid_ticks_are_collected_after_the_block_ticks() {
        use crate::tick::TickPriority;
        // Vanilla `ServerLevel.tick` runs `fluidTicks.tick` after the block ticks ran.
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        let active: FxHashSet<_> = std::iter::once(pos).collect();
        let (due, fresh) = (BlockPos::new(1, 64, 1), BlockPos::new(2, 64, 1));
        level.schedule_fluid_tick(&Fluid::WATER, due, 1, TickPriority::Normal);

        let mut ticks = TickData::default();
        level.get_tick_data(&mut ticks, &active, 0);
        // While the block ticks run, the due water tick still counts as scheduled, so a
        // neighbor update can't queue a second one.
        assert!(level.is_fluid_tick_scheduled(&due, &Fluid::WATER));
        level.schedule_fluid_tick(&Fluid::WATER, due, 1, TickPriority::Normal);
        // A tick scheduled now without delay still runs in this tick.
        level.schedule_fluid_tick(&Fluid::WATER, fresh, 0, TickPriority::Normal);
        level.collect_fluid_ticks(&mut ticks, &active);
        let ran: Vec<_> = ticks.fluid_ticks.iter().map(|t| t.position).collect();
        assert_eq!(ran, [due, fresh]);

        tick_level(&level, &mut ticks, &active);
        assert!(ticks.fluid_ticks.is_empty());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn fluid_ticks_save_with_the_level_time_during_block_ticks() {
        use crate::tick::TickPriority;
        // Vanilla `getTicksForSerialization` packs both queues with the same level time.
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        let active: FxHashSet<_> = std::iter::once(pos).collect();
        level.schedule_fluid_tick(
            &Fluid::WATER,
            BlockPos::new(1, 64, 1),
            5,
            TickPriority::Normal,
        );

        let mut ticks = TickData::default();
        level.get_tick_data(&mut ticks, &active, 0);
        // A save while the block ticks run.
        let saved = level
            .read_chunk_sync(&pos, |chunk| chunk.fluid_ticks.to_vec())
            .unwrap();
        assert_eq!(saved[0].delay, 4);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn draining_a_fluid_tick_saved_during_block_ticks_dirties_the_chunk() {
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        let active = std::iter::once(pos).collect();
        level.schedule_fluid_tick(
            &Fluid::WATER,
            BlockPos::new(1, 64, 1),
            1,
            TickPriority::Normal,
        );

        let mut ticks = TickData::default();
        level.get_tick_data(&mut ticks, &active, 0);
        let chunk = level.loaded_chunks.get(&pos).unwrap().value().clone();
        chunk.mark_dirty(false);
        assert_eq!(chunk.fluid_ticks.to_vec()[0].delay, 0);

        level.collect_fluid_ticks(&mut ticks, &active);
        assert_eq!(ticks.fluid_ticks.len(), 1);
        assert!(chunk.is_dirty());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn entities_loaded_mid_tick_count_from_the_next_tick() {
        use crate::tick::TickPriority;
        // Vanilla applies entity loads between ticks, so both phases of a tick agree and
        // the block tick still runs before the fluid tick.
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        set_entities_live(&level, pos, false);
        let active: FxHashSet<_> = std::iter::once(pos).collect();
        level.schedule_block_tick(
            &Block::OBSERVER,
            BlockPos::new(1, 64, 1),
            1,
            TickPriority::Normal,
        );
        level.schedule_fluid_tick(
            &Fluid::WATER,
            BlockPos::new(2, 64, 1),
            1,
            TickPriority::Normal,
        );

        let mut ticks = TickData::default();
        level.get_tick_data(&mut ticks, &active, 0);
        assert!(ticks.block_ticks.is_empty());
        // The async activation finishes between the block and the fluid phase.
        set_entities_live(&level, pos, true);
        level.collect_fluid_ticks(&mut ticks, &active);
        assert!(ticks.fluid_ticks.is_empty());

        tick_level(&level, &mut ticks, &active);
        assert_eq!((ticks.block_ticks.len(), ticks.fluid_ticks.len()), (1, 1));
        level.shutdown().await;
    }

    #[tokio::test]
    async fn refused_entity_chunk_is_not_cached() {
        use crate::chunk::{
            format::{anvil::WORLD_DATA_VERSION, pump::PumpFile},
            io::RegionFile,
        };
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[]);
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION + 1);
        let bytes = pumpkin_nbt::Nbt::new(String::new(), root).write();
        let entities = &level.level_folder.entities_folder;
        std::fs::create_dir_all(entities).unwrap();
        let mut region = PumpFile::open(&entities.join(PumpFile::file_name(pos)), pos).unwrap();
        region.stage_chunk(0, PumpFile::encode_chunk(bytes, &()).unwrap());
        region.flush(true).unwrap();
        drop(region);

        assert!(
            level
                .load_entity_chunk(pos)
                .await
                .is_err_and(|err| err.is_unsupported_version())
        );
        assert!(
            level
                .get_entity_chunk(pos)
                .await
                .data
                .lock()
                .unwrap()
                .is_empty()
        );
        assert!(level.get_entity_chunk_sync(&pos).is_none());
        level.shutdown().await;
    }

    #[tokio::test]
    async fn evicted_entity_chunk_stays_ready_until_the_tick_ends() {
        use crate::tick::TickPriority;
        let folder = TempDir::new().unwrap();
        let pos = Vector2::new(0, 0);
        let level = tick_test_level(&folder, &[pos]);
        let active: FxHashSet<_> = std::iter::once(pos).collect();
        let water = BlockPos::new(2, 64, 1);
        let mut ticks = TickData::default();
        level.schedule_fluid_tick(&Fluid::WATER, water, 1, TickPriority::Normal);
        level.get_tick_data(&mut ticks, &active, 0);
        // A cleanup task evicts the chunk between the block and the fluid phase.
        set_entities_live(&level, pos, false);
        level.loaded_entity_chunks.remove(&pos);
        level.collect_fluid_ticks(&mut ticks, &active);
        assert_eq!(ticks.fluid_ticks.len(), 1);

        level.schedule_fluid_tick(&Fluid::WATER, water, 1, TickPriority::Normal);
        tick_level(&level, &mut ticks, &active);
        assert!(ticks.fluid_ticks.is_empty());
        assert_eq!(ticks.chunks_waiting_for_entities, [pos]);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn ticks_of_different_chunks_run_in_schedule_order() {
        use crate::tick::TickPriority;
        // Vanilla `drainContainers`: chunks don't run one after another, their ticks merge by
        // (priority, schedule order).
        let folder = TempDir::new().unwrap();
        let (west, east) = (Vector2::new(0, 0), Vector2::new(1, 0));
        let level = tick_test_level(&folder, &[west, east]);
        for x in [17, 1, 18, 2] {
            level.schedule_block_tick(
                &Block::OBSERVER,
                BlockPos::new(x, 64, 1),
                2,
                TickPriority::Normal,
            );
        }

        let active = [west, east].into_iter().collect();
        let mut ticks = TickData::default();
        tick_level(&level, &mut ticks, &active);
        assert!(ticks.block_ticks.is_empty());
        tick_level(&level, &mut ticks, &active);
        let order: Vec<_> = ticks.block_ticks.iter().map(|t| t.position.0.x).collect();
        assert_eq!(order, [17, 1, 18, 2]);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn generating_entity_chunk_twice_keeps_existing_records() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(0, 0);

        level.spawn_entity_generation(pos);
        let first = level.get_entity_chunk(pos).await;
        first.data.lock().unwrap().push(NbtCompound::new());
        first.mark_dirty(true);

        level.spawn_entity_generation(pos);
        let cached = level.get_entity_chunk(pos).await;
        assert!(Arc::ptr_eq(&first, &cached));
        assert_eq!(cached.data.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_fetch_sees_earlier_publication_and_blocks_unload_until_the_last_ticket_drops() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(314, 271);
        let published = crate::chunk::ChunkData::empty_sync(pos.x, pos.y);
        // Publication won the race between the caller's first lookup and registration.
        level.loaded_chunks.insert(pos, published.clone());
        level.chunk_listener.process_new_chunk(pos, &published);
        let (chunk, first) = futures::FutureExt::now_or_never(level.fetch_chunk(pos, false))
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&chunk, &published));
        let second = level.retain_chunk(pos).await.unwrap();
        let reserved = || level.unload_reservations.lock().unwrap().contains(pos);
        assert!(reserved());
        drop(first);
        assert!(reserved());
        drop(second);
        assert!(!reserved());
        assert!(!level.is_chunk_retained(&pos));
        level.loaded_chunks.remove(&pos);
        level.shutdown().await;
    }

    #[tokio::test]
    async fn a_cancelled_fetch_drops_its_force_ticket() {
        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let pos = Vector2::new(314, 271);
        let mut pending = Box::pin(level.fetch_chunk(pos, false));
        assert!(futures::FutureExt::now_or_never(pending.as_mut()).is_none());
        assert!(level.is_chunk_retained(&pos));
        level.cancel_token.cancel();
        assert!(pending.await.is_none());
        assert!(!level.is_chunk_retained(&pos));
        assert!(!level.unload_reservations.lock().unwrap().contains(pos));
        level.shutdown().await;
    }

    #[tokio::test]
    async fn deletion_waits_for_a_decoded_entity_read_to_publish()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().into(),
            0,
            Dimension::OVERWORLD,
        )?;
        let pos = Vector2::new(32, 0);
        let entity = Arc::new(ChunkEntityData {
            x: pos.x,
            z: pos.y,
            ..Default::default()
        });
        entity.finish_generation(7, vec![NbtCompound::new()]);
        level.sync_entity_chunks(&[(pos, entity)]).await?;

        let read = level.entity_reads.read().await;
        let decoded = level.load_single_entity_chunk(pos).await?;
        let mut deletion = std::pin::pin!(level.delete_stored_chunk(pos));
        assert!(futures::poll!(&mut deletion).is_pending());
        drop(level.cache_entity_chunk(pos, decoded));
        drop(read);
        assert!(deletion.await);
        assert!(level.get_entity_chunk_sync(&pos).is_none());
        let fresh = level.get_entity_chunk(pos).await;
        assert!(fresh.data.lock().unwrap().is_empty());
        assert_eq!(fresh.applied_generation.load(Ordering::Acquire), 0);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn failed_entity_reset_leaves_terrain_intact() -> Result<(), Box<dyn std::error::Error>> {
        use crate::chunk::{format::pump::PumpFile, io::RegionFile};

        let folder = TempDir::new()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().into(),
            0,
            Dimension::OVERWORLD,
        )?;
        let pos = Vector2::new(0, 0);
        let terrain = ChunkData::empty_sync(0, 0);
        terrain.mark_dirty(true);
        level.write_chunks(vec![(pos, terrain)]).await;
        level.chunk_saver.flush_all().await;
        std::fs::create_dir(
            level
                .level_folder
                .entities_folder
                .join(PumpFile::file_name(pos)),
        )?;
        assert!(!level.delete_chunk(pos).await);
        assert!(level.is_chunk_generated(pos).await);
        level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn failed_terrain_reset_keeps_the_entity_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::chunk::{format::pump::PumpFile, io::RegionFile};

        let folder = TempDir::new()?;
        let open = || {
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().into(),
                0,
                Dimension::OVERWORLD,
            )
        };
        let pos = Vector2::new(0, 0);
        let level = open()?;
        let entity = Arc::new(ChunkEntityData::default());
        entity.finish_generation(7, vec![NbtCompound::new()]);
        level.sync_entity_chunks(&[(pos, entity)]).await?;
        let path = level
            .level_folder
            .region_folder
            .join(PumpFile::file_name(pos));
        std::fs::create_dir(&path)?;
        for _ in 0..2 {
            assert!(!level.delete_chunk(pos).await);
            assert!(!level.level_folder.reset_file().try_exists()?);
            let saved = level.load_single_entity_chunk(pos).await?;
            assert_eq!(saved.applied_generation.load(Ordering::Acquire), 7);
            assert_eq!(saved.data.lock().unwrap().len(), 1);
        }
        std::fs::remove_dir(path)?;
        level.shutdown().await;
        let reopened = open()?;
        let saved = reopened.load_entity_chunk(pos).await?;
        assert_eq!(saved.applied_generation.load(Ordering::Acquire), 7);
        assert_eq!(saved.data.lock().unwrap().len(), 1);
        drop(saved);
        assert!(reopened.delete_chunk(pos).await);
        assert!(!reopened.level_folder.reset_file().try_exists()?);
        reopened.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_reset_restores_receipt_only_if_terrain_survived()
    -> Result<(), Box<dyn std::error::Error>> {
        for terrain_deleted in [false, true] {
            let folder = TempDir::new()?;
            let open = || {
                Level::from_root_folder(
                    &LevelConfig::default(),
                    folder.path().into(),
                    0,
                    Dimension::OVERWORLD,
                )
            };
            let level = open()?;
            let pos = Vector2::new(-33, 2);
            let terrain = ChunkData::empty_sync(pos.x, pos.y);
            terrain.mark_dirty(true);
            level.write_chunks(vec![(pos, terrain)]).await;
            level.chunk_saver.flush_all().await;
            let entity = Arc::new(ChunkEntityData {
                x: pos.x,
                z: pos.y,
                ..Default::default()
            });
            entity.finish_generation(7, vec![]);
            level.sync_entity_chunks(&[(pos, entity.clone())]).await?;
            level.backup_entity_chunk(entity).await?;
            assert!(
                level
                    .entity_saver
                    .try_delete_chunk(&level.level_folder, pos)
                    .await?
            );
            if terrain_deleted {
                assert!(
                    level
                        .chunk_saver
                        .try_delete_chunk(&level.level_folder, pos)
                        .await?
                );
            }
            level.shutdown().await;

            let reopened = open()?;
            assert!(!reopened.level_folder.reset_file().try_exists()?);
            let saved = reopened.load_entity_chunk(pos).await?;
            assert_eq!(
                saved.applied_generation.load(Ordering::Acquire),
                if terrain_deleted { 0 } else { 7 }
            );
            reopened.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_move_recovers_only_the_committed_copy()
    -> Result<(), Box<dyn std::error::Error>> {
        use uuid::Uuid;

        let origin = Vector2::new(0, 0);
        let destination = Vector2::new(32, 0);
        for destination_written in [true, false] {
            for first in [origin, destination] {
                let folder = TempDir::new()?;
                let open = || {
                    Level::from_root_folder(
                        &LevelConfig::default(),
                        folder.path().into(),
                        0,
                        Dimension::OVERWORLD,
                    )
                };
                let level = open()?;
                let uuid = Uuid::new_v4();
                let transaction = Uuid::new_v4();
                let mut record = NbtCompound::new();
                record.put_uuid("UUID", uuid);
                let source = level.get_entity_chunk(origin).await;
                source.finish_generation(42, vec![record.clone()]);
                level
                    .sync_generated_entities(std::iter::once(&source))
                    .await?;
                level
                    .record_entity_moves(vec![EntityMove {
                        origin: [0, 0],
                        destination: [32, 0],
                        uuid,
                        root: uuid,
                        transaction,
                    }])
                    .await?;
                let replacement = level.record_entity_moves(Vec::new()).await.unwrap_err();
                assert_eq!(replacement.kind(), std::io::ErrorKind::AlreadyExists);
                if destination_written {
                    let arrival = level.get_entity_chunk(destination).await;
                    record.put_uuid("PumpkinMove", transaction);
                    arrival.data.lock().unwrap().push(record);
                    arrival.mark_dirty(true);
                    level.sync_entity_chunks(&[(destination, arrival)]).await?;
                }

                // Simulate a restart without allowing the normal save to retire the origin.
                let reopened = open()?;
                reopened.load_entity_chunk(first).await?;
                let original = reopened.load_entity_chunk(origin).await?;
                let moved = reopened.load_entity_chunk(destination).await?;
                assert_eq!(original.applied_generation.load(Ordering::Acquire), 42);
                assert_eq!(
                    original.data.lock().unwrap().len(),
                    usize::from(!destination_written)
                );
                assert_eq!(
                    moved.data.lock().unwrap().len(),
                    usize::from(destination_written)
                );
                reopened.shutdown().await;
                level.shutdown().await;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_waits_for_dispatched_deletions_only() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (send, accepted) = tokio::sync::oneshot::channel();
        let (writer, result) = tokio::sync::oneshot::channel();
        send.send(result).unwrap();
        cancel.cancel();
        let mut deletion = std::pin::pin!(Level::await_deletion(&cancel, accepted));
        assert!(futures::poll!(&mut deletion).is_pending());
        writer.send(true).unwrap();
        assert!(deletion.await);

        let (send, queued) = tokio::sync::oneshot::channel();
        assert!(!Level::await_deletion(&cancel, queued).await);
        assert!(send.is_closed());
    }

    #[tokio::test]
    async fn deleting_an_unloaded_chunk_needs_no_gameplay_region()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = TempDir::new()?;
        let config = LevelConfig {
            region_tick_scheduler: true,
            ..Default::default()
        };
        let level = Level::from_root_folder(
            &config,
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let pos = Vector2::new(320, 16);
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        chunk.mark_dirty(true);
        level.write_chunks(vec![(pos, chunk.clone())]).await;
        level.chunk_saver.flush_all().await;
        assert!(level.is_chunk_generated(pos).await);
        level.loaded_chunks.insert(pos, chunk);
        assert!(!level.delete_chunk(pos).await);
        level.loaded_chunks.remove(&pos);
        let cached = level.get_entity_chunk(pos).await;
        assert!(!level.delete_chunk(pos).await);
        drop(cached);
        assert!(level.regions().region_at(pos).is_none());
        assert!(tokio::time::timeout(Duration::from_secs(5), level.delete_chunk(pos)).await?);
        assert!(!level.is_chunk_generated(pos).await);
        assert!(!level.delete_chunk(pos).await);
        assert!(!level.is_chunk_loaded(&pos));
        level.regions().close_and_wait().await?;
        assert!(!level.delete_chunk(pos).await);
        level.shutdown().await;
        assert!(!level.delete_chunk(pos).await);
        Ok(())
    }

    // TODO: this fails at times, in full runs more often than alone: a chunk fetch times out.
    #[tokio::test]
    async fn saved_pump_chunk_waits_for_its_custom_biome() {
        use crate::biome::custom;
        use crate::chunk::palette::BiomePalette;

        let folder = TempDir::new().unwrap();
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )
        .unwrap();
        let old_id = 243;
        let new_id = 244;
        let name = "pumpkin_test:late_pump_biome";
        let pos = Vector2::new(0, 0);
        let marker = Block::DIAMOND_BLOCK.default_state.id;
        custom::register(old_id, name);
        let saved = ChunkData::empty_sync(0, 0);
        saved.light_populated.store(true, Ordering::Relaxed);
        saved.section.biome_sections.write().unwrap()[0] = BiomePalette::Homogeneous(old_id);
        saved.set_block_absolute_y(0, 64, 0, marker);
        saved.mark_dirty(true);
        level.write_chunks(vec![(pos, saved)]).await;
        level.chunk_saver.flush_all().await;

        custom::register(old_id, "pumpkin_test:late_pump_reused_id");
        let chunk = level.try_get_or_fetch_chunk(pos, Arc::clone);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), chunk)
                .await
                .expect("a missing plugin must not keep a force ticket alive")
                .is_none()
        );
        assert!(!level.is_chunk_loaded(&pos));

        custom::register(new_id, name);
        let loaded = tokio::time::timeout(
            Duration::from_secs(5),
            level.get_or_fetch_chunk(pos, Arc::clone),
        )
        .await
        .expect("saved chunk loads after its biome is registered");
        assert_eq!(loaded.section.get_block_absolute_y(0, 64, 0), Some(marker));
        assert_eq!(
            loaded.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(new_id)
        );
        level.shutdown().await;
    }

    #[tokio::test]
    async fn dimension_paths_26_2() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        let config = LevelConfig::default();

        let overworld_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD).unwrap();
        assert_eq!(
            overworld_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("overworld")
        );
        assert_eq!(
            overworld_level.level_folder.region_folder,
            root.join("dimensions")
                .join("minecraft")
                .join("overworld")
                .join("region")
        );

        let nether_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_NETHER).unwrap();
        assert_eq!(
            nether_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("the_nether")
        );

        let end_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_END).unwrap();
        assert_eq!(
            end_level.level_folder.dim_folder,
            root.join("dimensions").join("minecraft").join("the_end")
        );
    }

    #[tokio::test]
    async fn legacy_dimension_fallback() {
        let temp_dir = TempDir::new().unwrap();
        let root = temp_dir.path().to_path_buf();
        let config = LevelConfig::default();

        // Create legacy directories
        std::fs::create_dir_all(root.join("region")).unwrap();
        std::fs::create_dir_all(root.join("DIM-1").join("region")).unwrap();
        std::fs::create_dir_all(root.join("DIM1").join("region")).unwrap();

        let overworld_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD).unwrap();
        assert_eq!(overworld_level.level_folder.dim_folder, root);

        let nether_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_NETHER).unwrap();
        assert_eq!(nether_level.level_folder.dim_folder, root.join("DIM-1"));

        let end_level =
            Level::from_root_folder(&config, root.clone(), 0, Dimension::THE_END).unwrap();
        assert_eq!(end_level.level_folder.dim_folder, root.join("DIM1"));
    }
}
