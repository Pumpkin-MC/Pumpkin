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

use crate::chunk_system::{ChunkListener, ChunkLoading, GenerationSchedule, LevelChannel};
use crate::coordination::{GeneratorSnapshot, WorldCoordinator};
use crate::generation::generator::WorldGenerator;
use crate::lighting::DynamicLightEngine;
use crate::tick::region::{RegionTickScheduler, sample_chunk, step_scheduled};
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
    tick::{ActiveChunks, OrderedTick, ScheduledTick, TickPriority, order},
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
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, trace, warn};
// use tokio::runtime::Handle;
use tokio::{
    select,
    sync::{
        mpsc::{self, Receiver},
        oneshot,
    },
    task::JoinHandle,
};
use tokio_util::task::TaskTracker;

const ENTITY_CHUNK_CHANNEL_CAPACITY: usize = 64;

pub type SyncChunk = Arc<ChunkData>;
pub type SyncEntityChunk = Arc<ChunkEntityData>;

/// Flushes world-owned chunk state (such as live block entities) into `chunk`
/// immediately before it is persisted or unloaded.
pub trait ChunkSaveHook: Send + Sync {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool);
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

    /// Chunks available to gameplay. A loading ticket can keep a chunk
    /// here after the last player has stopped watching it.
    pub loaded_chunks: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    pub(crate) io_lock: crate::chunk_system::IOLock,
    pub(crate) loaded_chunk_changes: Arc<LoadedChunkChanges>,
    loaded_active_chunks: ArcSwapOption<LoadedActiveChunks>,
    pub(crate) regions: Arc<crate::region::RegionDirectory>,
    pub(crate) finishing_veins: Mutex<FxHashSet<Vector2<i32>>>,
    loaded_entity_chunks: Arc<DashMap<Vector2<i32>, SyncEntityChunk, FxBuildHasher>>,
    pub chunks_with_scheduled_ticks: Arc<dashmap::DashSet<Vector2<i32>>>,
    pub chunk_loading: Mutex<ChunkLoading>,

    chunk_watchers: Arc<DashMap<Vector2<i32>, usize>>,

    pub chunk_saver: Arc<ChunkSaver>,
    entity_saver: Arc<EntitySaver>,

    coordinator: WorldCoordinator,
    region_tick_scheduler: Option<RegionTickScheduler>,

    /// Handles runtime lighting updates
    pub light_engine: DynamicLightEngine,

    /// Tracks tasks associated with this world instance
    tasks: TaskTracker,
    pub rt_handle: OnceLock<tokio::runtime::Handle>,
    pub chunk_system_tasks: TaskTracker,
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

    pending_entity_generations: Arc<DashMap<Vector2<i32>, Vec<oneshot::Sender<SyncEntityChunk>>>>,

    pub(crate) pending_deletions:
        SegQueue<(Vector2<i32>, oneshot::Sender<oneshot::Receiver<bool>>)>,
    pub level_channel: Arc<LevelChannel>,
    pub thread_tracker: Mutex<Vec<thread::JoinHandle<()>>>,
    pub chunk_listener: Arc<ChunkListener>,
}

/// The block, fluid, and random ticks collected for the world to run.
///
/// Collection has already advanced the scheduled queues. Keep these lists
/// until the callbacks finish, even when a region misses its deadline.
#[derive(Default)]
pub struct TickData {
    pub block_ticks: Vec<OrderedTick<&'static Block>>,
    pub fluid_ticks: Vec<OrderedTick<&'static Fluid>>,
    pub random_ticks: Vec<RandomTickSample>,
}

/// A sampled position and the kinds of random tick it needs.
///
/// Both flags can be set when a block and its fluid tick at the same position.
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

/// Defers unload of a generated vein's owner while its pending work is
/// recorded, or of a neighboring chunk while water can flow into it.
pub struct VeinOwner<'a> {
    level: &'a Level,
    pos: Vector2<i32>,
}

impl Drop for VeinOwner<'_> {
    fn drop(&mut self) {
        self.level
            .finishing_veins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.pos);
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

        Ok(Self {
            root_folder,
            dim_folder,
            region_folder,
            entities_folder,
            poi_folder,
        })
    }
}

struct FetchTicket<'a> {
    level: &'a Level,
    pos: Vector2<i32>,
}

impl Drop for FetchTicket<'_> {
    fn drop(&mut self) {
        let mut loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loading.remove_force_ticket(self.pos);
        loading.send_change();
    }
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

        if let Some(cache) = world_gen.global_structure_cache() {
            cache.ensure_strongholds_generated();
        }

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

        let pending_entity_generations = Arc::new(DashMap::new());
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
            schedule_tick_counts: AtomicU64::new(0),
            loaded_chunks: Arc::default(),
            io_lock: Arc::default(),
            loaded_chunk_changes: Arc::default(),
            loaded_active_chunks: ArcSwapOption::empty(),
            regions: Arc::default(),
            finishing_veins: Mutex::default(),
            loaded_entity_chunks: Arc::default(),
            chunks_with_scheduled_ticks: Arc::new(dashmap::DashSet::new()),
            chunk_loading: Mutex::new(ChunkLoading::new(level_channel.clone())),
            chunk_watchers: Arc::new(DashMap::new()),
            tasks: TaskTracker::new(),
            rt_handle,
            chunk_system_tasks: TaskTracker::new(),
            cancel_token: CancellationToken::new(),
            shut_down_chunk_system: AtomicBool::new(false),
            should_save: AtomicBool::new(false),
            should_unload: AtomicBool::new(false),
            save_enabled: AtomicBool::new(true),
            autosave_ticks: level_config.autosave_ticks,
            pending_entity_generations,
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
    /// This requires a multithreaded runtime when called from within Tokio.
    /// Asynchronous callers should use [`Self::update_world_gen`] instead.
    pub fn set_world_gen(&self, generator: Arc<WorldGenerator>) -> Result<(), String> {
        let runtime = self.world_runtime()?;
        let update = self.update_world_gen(None, move |_| Ok((generator, ())));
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
        self.rt_handle
            .get()
            .cloned()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
            .ok_or_else(|| "world coordination requires an active runtime".to_string())
    }

    /// Applies a short change to the current generator on the world scheduler.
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
        let arc_chunk = self
            .loaded_entity_chunks
            .entry(pos)
            .or_insert_with(|| {
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    ..Default::default()
                })
            })
            .clone();

        if let Some((_, waiters)) = self.pending_entity_generations.remove(&pos) {
            for tx in waiters {
                let _ = tx.send(arc_chunk.clone());
            }
        }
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

    /// Stops regional work and generator updates, then drains level tasks and flushes saves.
    ///
    /// Release any regions held by the caller first. Shutdown waits for their
    /// running operations to finish before it stops the chunk system.
    pub async fn shutdown(&self) {
        self.regions.close_and_wait().await;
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
        self.loaded_entity_chunks.clear();

        self.write_entity_chunks(chunks_to_write).await;

        self.flush_all_regions().await;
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
            level.write_entity_chunks(chunks_to_process.clone()).await;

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

    /// Collects random ticks and advances scheduled queues for one world tick.
    ///
    /// Use [`Self::get_tick_data_except`] when some regions are still finishing
    /// an earlier tick.
    pub fn get_tick_data(
        &self,
        active_chunks: &FxHashSet<Vector2<i32>>,
        random_tick_speed: i64,
    ) -> TickData {
        self.get_tick_data_except(
            active_chunks,
            random_tick_speed,
            &crate::region::DeferredRegions::default(),
        )
    }

    /// Collects ticks for the chunks allowed by `deferred`.
    ///
    /// The active set only controls random ticks. Scheduled updates can
    /// also run outside that set, so removing a chunk from `active_chunks`
    /// alone would still advance its block and fluid queues.
    pub fn get_tick_data_except(
        &self,
        active_chunks: &FxHashSet<Vector2<i32>>,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        self.collect_ticks(active_chunks.iter(), random_tick_speed, deferred)
    }

    /// Collects the same updates as [`Self::get_tick_data_except`] using the
    /// loaded positions shared with weather and spawning for this tick.
    pub fn collect_chunk_ticks(
        &self,
        active_chunks: &Arc<ActiveChunks>,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        let loaded = self.loaded_active_chunks(active_chunks);
        self.collect_ticks(loaded.iter(), random_tick_speed, deferred)
    }

    fn collect_ticks<'a>(
        &self,
        active_chunks: impl ExactSizeIterator<Item = &'a Vector2<i32>> + Clone,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        if let Some(scheduler) = &self.region_tick_scheduler {
            match scheduler.tick_sync_except(
                &self.loaded_chunks,
                &self.chunks_with_scheduled_ticks,
                active_chunks.clone(),
                random_tick_speed.max(0),
                rand::random(),
                deferred,
            ) {
                Ok(ticks) => return ticks,
                Err(pumpkin_scheduler::SchedulerError::QueueBytesFull { .. }) => {
                    let speed = RegionTickScheduler::serial_sample_speed(
                        active_chunks.len(),
                        random_tick_speed,
                    );
                    warn!(
                        "Regional tick buffers are full, collecting serially at random tick speed {speed}"
                    );
                    return scheduler
                        .run_serial(|| self.get_tick_data_serial(active_chunks, speed, deferred))
                        .unwrap_or_default();
                }
                Err(err) => warn!("Failed to collect region ticks before commit: {err}"),
            }
        }
        let collect = || self.get_tick_data_serial(active_chunks, random_tick_speed, deferred);
        if let Some(scheduler) = &self.region_tick_scheduler {
            return scheduler.run_serial(collect).unwrap_or_default();
        }
        collect()
    }

    fn get_tick_data_serial<'a>(
        &self,
        active_chunks: impl ExactSizeIterator<Item = &'a Vector2<i32>>,
        random_tick_speed: i64,
        deferred: &crate::region::DeferredRegions,
    ) -> TickData {
        let mut ticks = TickData::default();
        if random_tick_speed > 0 {
            ticks
                .random_ticks
                .reserve((active_chunks.len() * 3).next_power_of_two());
        }
        for pos in active_chunks {
            if deferred.contains_chunk(*pos) {
                continue;
            }
            if let Some(chunk) = self.loaded_chunks.get(pos) {
                sample_chunk(
                    chunk.value(),
                    random_tick_speed.max(0),
                    rand::random,
                    &mut ticks.random_ticks,
                );
            }
        }
        let scheduled: Vec<_> = self
            .chunks_with_scheduled_ticks
            .iter()
            .map(|pos| *pos)
            .collect();
        for pos in scheduled {
            if deferred.contains_chunk(pos) {
                continue;
            }
            step_scheduled(
                &self.loaded_chunks,
                &self.chunks_with_scheduled_ticks,
                pos,
                &mut ticks,
            );
        }
        ticks.block_ticks.sort_unstable();
        ticks.fluid_ticks.sort_unstable();
        ticks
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

        // if the difference is too big, we can shrink the loaded chunks
        // (1024 chunks is the equivalent to a 32x32 chunks area)
        if self.chunk_watchers.capacity() - self.chunk_watchers.len() >= 4096 {
            self.chunk_watchers.shrink_to_fit();
        }

        if self.loaded_chunks.capacity() - self.loaded_chunks.len() >= 4096 {
            self.loaded_chunks.shrink_to_fit();
        }

        if self.loaded_entity_chunks.capacity() - self.loaded_entity_chunks.len() >= 4096 {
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

    /// Returns None if a saved chunk cannot load, for example when its biome is unavailable.
    pub async fn try_get_or_fetch_chunk<R, F: Fn(&SyncChunk) -> R>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        f: F,
    ) -> Option<R> {
        if let Some(res) = self.read_chunk_sync(&pos, &f) {
            return Some(res);
        }
        let chunk = self.fetch_chunk(pos).await?;
        if self.loaded_chunks.insert(pos, chunk.clone()).is_none() {
            self.regions.chunk_changed(pos);
            self.loaded_chunk_changes
                .push(LoadedChunkChange::Loaded(pos));
        }
        Some(f(&chunk))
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
        if self.is_chunk_loaded(&pos)
            || self.is_chunk_retained(&pos)
            || self.pending_entity_generations.contains_key(&pos)
        {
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
        let chunk_deleted = self.chunk_saver.delete_chunk(&self.level_folder, pos).await;
        let entity_deleted = self
            .entity_saver
            .delete_chunk(&self.level_folder, pos)
            .await;
        chunk_deleted || entity_deleted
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

    pub fn loaded_chunk_changes(&self) -> impl Iterator<Item = LoadedChunkChange> + '_ {
        std::iter::from_fn(|| self.loaded_chunk_changes.pending.pop())
    }

    #[must_use]
    pub const fn regions(&self) -> &Arc<crate::region::RegionDirectory> {
        &self.regions
    }

    /// Applies pending chunk and member changes to the gameplay region map.
    ///
    /// Call this between gameplay phases, after releasing the level's regions.
    /// A merge or split may have to wait for operations in the old regions
    /// to finish. Calling from inside one of the level's regions returns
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

    async fn fetch_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> Option<SyncChunk> {
        let recv = self.chunk_listener.add_single_chunk_listener(pos);

        {
            let mut lock = self
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lock.add_force_ticket(pos);
            lock.send_change();
        };

        let _ticket = FetchTicket { level: self, pos };
        // The scheduler drops listeners for chunks waiting on a plugin.
        recv.await
            .ok()?
            .inspect_err(|err| {
                error!("Failed to fetch chunk ({}, {}): {err}", pos.x, pos.y);
            })
            .ok()
    }

    async fn load_single_entity_chunk(
        &self,
        pos: Vector2<i32>,
    ) -> Result<(SyncEntityChunk, bool), ChunkReadingError> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        self.entity_saver
            .fetch_chunks(&self.level_folder, &[pos], tx)
            .await;

        match rx.recv().await {
            Some(LoadedData::Loaded(chunk)) => Ok((chunk, false)),
            Some(LoadedData::Error((_, err))) => Err(err),
            _ => Err(ChunkReadingError::ChunkNotExist),
        }
    }

    fn cache_entity_chunk(&self, pos: Vector2<i32>, chunk: SyncEntityChunk) -> SyncEntityChunk {
        self.loaded_entity_chunks
            .entry(pos)
            .or_insert(chunk)
            .clone()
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
                    } else {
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
                    let (tx, mut rx) = tokio::sync::mpsc::channel::<
                        LoadedData<SyncEntityChunk, ChunkReadingError>,
                    >(to_fetch.len());

                    let read = level.entity_saver.fetch_chunks(&level.level_folder, &to_fetch, tx);
                    let (sent, ()) = tokio::join!(deliver_cached, read);
                    if sent.is_err() {
                        return;
                    }

                    while let Some(data) = rx.recv().await {
                        match data {
                            LoadedData::Loaded(chunk) => {
                                let pos = Vector2::new(chunk.x, chunk.z);
                                let chunk = level.cache_entity_chunk(pos, chunk);
                                if sender.send((Arc::downgrade(&chunk), true)).await.is_err() {
                                    return;
                                }
                            }
                            LoadedData::Error((pos, err)) if err.is_unsupported_data_version() => {
                                tracing::error!(
                                    "Refusing to load entity chunk ({}, {}) (leaving stored chunk untouched): {err}",
                                    pos.x,
                                    pos.y
                                );
                            }
                            LoadedData::Missing(pos) | LoadedData::Error((pos, _)) => {
                                let (tx, rx) = oneshot::channel();
                                match level.pending_entity_generations.entry(pos) {
                                    dashmap::mapref::entry::Entry::Occupied(mut entry) => {
                                        entry.get_mut().push(tx);
                                    }
                                    dashmap::mapref::entry::Entry::Vacant(entry) => {
                                        entry.insert(vec![tx]);
                                        level.spawn_entity_generation(pos);
                                    }
                                }
                                // A player waiting for terrain can leave the channel full.
                                // Keep the send in this task so shutdown cancels it too.
                                if let Ok(chunk) = rx.await
                                    && sender.send((Arc::downgrade(&chunk), true)).await.is_err()
                                {
                                    return;
                                }
                            }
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

    pub async fn get_entity_chunk(self: &Arc<Self>, pos: Vector2<i32>) -> SyncEntityChunk {
        if let Some(chunk) = self.loaded_entity_chunks.get(&pos) {
            return chunk.clone();
        }

        match self.load_single_entity_chunk(pos).await {
            Ok((chunk, _)) => self.cache_entity_chunk(pos, chunk),
            Err(err) if err.is_unsupported_data_version() => {
                error!(
                    "Refusing to load entity chunk ({}, {}) (leaving stored chunk untouched): {err}",
                    pos.x, pos.y
                );
                // Return an uncached empty chunk so callers cannot save over the stored chunk.
                Arc::new(ChunkEntityData {
                    x: pos.x,
                    z: pos.y,
                    ..Default::default()
                })
            }
            Err(err) => {
                if !matches!(err, ChunkReadingError::ChunkNotExist) {
                    warn!("Failed to load entity chunk {},{}: {err}", pos.x, pos.y);
                }
                let (tx, rx) = oneshot::channel();
                match self.pending_entity_generations.entry(pos) {
                    dashmap::mapref::entry::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(tx);
                    }
                    dashmap::mapref::entry::Entry::Vacant(entry) => {
                        entry.insert(vec![tx]);
                        self.spawn_entity_generation(pos);
                    }
                }
                rx.await.unwrap_or_else(|_| {
                    self.cache_entity_chunk(
                        pos,
                        Arc::new(ChunkEntityData {
                            x: pos.x,
                            z: pos.y,
                            ..Default::default()
                        }),
                    )
                })
            }
        }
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
        self.chunk_saver
            .save_chunks(&self.level_folder, terrain)
            .await?;
        self.chunk_saver.sync_regions(positions).await?;
        self.entity_saver
            .save_chunks(&self.level_folder, entities)
            .await?;
        self.entity_saver.sync_regions(positions).await
    }

    pub async fn write_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncChunk)>) {
        if chunks_to_write.is_empty() {
            return;
        }

        let chunk_saver = self.chunk_saver.clone();
        let level_folder = self.level_folder.clone();

        trace!("Sending chunks to ChunkIO {:}", chunks_to_write.len());
        if let Err(error) = chunk_saver
            .save_chunks(&level_folder, chunks_to_write)
            .await
        {
            error!("Failed writing Chunk to disk {error}");
        }
    }

    pub async fn write_entity_chunks(&self, chunks: Vec<(Vector2<i32>, SyncEntityChunk)>) {
        if let Err(error) = self.save_entity_chunks(chunks).await {
            error!("Failed writing entity chunks to disk: {error}");
        }
    }

    /// Save each new batch at its origin before a live snapshot can move its
    /// records to another region file. The caller holds the activation locks.
    pub async fn sync_generated_entities<'a>(
        &self,
        chunks: impl Iterator<Item = &'a SyncEntityChunk>,
    ) -> Result<(), crate::chunk::ChunkWritingError> {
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
            .finishing_veins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pos)
        {
            return None;
        }
        let guard = VeinOwner { level: self, pos };
        (self.read_chunk_sync(&pos, |loaded| Arc::ptr_eq(loaded, owner)) == Some(true))
            .then_some(guard)
    }

    pub fn read_chunk_sync<R, F: Fn(&SyncChunk) -> R>(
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

    fn schedule_block_tick_inner(
        &self,
        block: &'static Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
        persist: bool,
    ) {
        let tick_order = order::next_entity_order()
            .unwrap_or_else(|| self.schedule_tick_counts.fetch_add(1, Ordering::Relaxed));
        let scheduled_tick = ScheduledTick {
            delay,
            position: block_pos,
            priority,
            value: block,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk.block_ticks.schedule_tick(&scheduled_tick, tick_order);
                if persist {
                    chunk.mark_dirty(true);
                }
            })
            .is_some()
        {
            self.chunks_with_scheduled_ticks.insert(chunk_pos);
        }
    }

    pub fn schedule_fluid_tick(
        &self,
        fluid: &'static Fluid,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        let tick_order = order::next_entity_order()
            .unwrap_or_else(|| self.schedule_tick_counts.fetch_add(1, Ordering::Relaxed));
        let scheduled_tick = ScheduledTick {
            delay,
            position: block_pos,
            priority,
            value: fluid,
        };

        let chunk_pos = block_pos.chunk_position();
        if self
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk.fluid_ticks.schedule_tick(&scheduled_tick, tick_order);
            })
            .is_some()
        {
            self.chunks_with_scheduled_ticks.insert(chunk_pos);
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
            level.schedule_block_tick(
                &Block::STONE,
                BlockPos::new(pos.x * 16, 0, pos.y * 16),
                0,
                TickPriority::Normal,
            );
        }
        let first = level.get_tick_data(&active, 0);
        assert_eq!(first.block_ticks.len(), 2);
        assert_eq!(
            level.region_tick_scheduler.as_ref().unwrap().region_count(),
            2
        );
        assert!(level.get_tick_data(&active, 0).block_ticks.is_empty());

        level.schedule_block_tick(
            &Block::STONE,
            BlockPos::new(512, 0, 0),
            0,
            TickPriority::Normal,
        );
        let fallback = level.get_tick_data(&active, i64::MAX);
        assert_eq!(fallback.block_ticks.len(), 1);
        assert!(level.get_tick_data(&active, 0).block_ticks.is_empty());
        level.shutdown().await;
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
            while level.loaded_entity_chunks.len() <= receiver.max_capacity() {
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
        level.regions().close_and_wait().await;
        assert!(!level.delete_chunk(pos).await);
        level.shutdown().await;
        assert!(!level.delete_chunk(pos).await);
        Ok(())
    }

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
