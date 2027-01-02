//! A [`World`] brings together the chunks, players, and entities in one dimension.
//!
//! A chunk can be loaded long before a player gets close enough for its
//! mobs to tick. Conversely, a player can move into a chunk while the
//! server is still loading it. The world keeps track of which chunks are
//! active for simulation and asks the [`Level`] which are available.
//!
//! # Access to the world
//!
//! With regional ticking enabled, the world groups work by the parts of
//! the dimension it can affect. A block update usually needs one region.
//! Taking a vehicle through a portal can involve its passengers and a
//! destination in another world. The [region] module handles both cases.
//!
//! The size of a region depends on which cells are occupied. Even a single
//! region can contain enough mobs to keep several workers busy. The world
//! can divide those entities into [islands](entity_islands) for one tick
//! without changing the region boundaries.

use crate::block::entities::changes::ChangeQueues;
use crate::block::entities::piston::PistonBlockEntity;
use crate::block::entities::{BlockEntity, block_entity_from_nbt};
use crate::world::redstone::moving_blocks::MovingBlocks;
use crossbeam::channel::Receiver;
use dashmap::DashMap;
use pumpkin_data::chunk::Biome;
use pumpkin_protocol::bedrock::client::block_actor_data::CBlockActorData;
use pumpkin_world::generation::entity::{GeneratedEntity, GenerationSpawn};
use pumpkin_world::level::SyncEntityChunk;
use pumpkin_world::region::{RegionDirectory, RegionMember};
use pumpkin_world::world_info::data_files::{read_forced_chunks, read_raids};
use rayon::prelude::*;
use std::sync::atomic::Ordering;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, RwLock, Weak};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::{debug, error, trace, warn};

pub mod chunks;
pub use chunks::{chunker, generation_cache, world_portal::WorldPortal};
pub mod entities;
pub(crate) use entities::EntityIndex;
pub use entities::{entity_islands, entity_tracker};
mod block_update;
mod blocks;
pub(crate) use blocks::breaking::BlockBreakingProgress;
mod broadcast;
mod collision;
mod effects;
mod entity_persistence;
pub mod explosion;
pub mod game_event;
mod info;
mod persistence;
mod plugin_events;
mod raycast;
mod shared_gameplay;
mod shutdown;
use entity_persistence::GeneratedSpawns;
mod player_search;
pub(crate) use game_event::vibration;
pub mod loot;
pub mod map;
pub mod poi;
pub use poi::poi_scan;
pub mod portal;
pub mod raid;
pub mod random_sequences;
pub mod redstone;
pub mod region;
#[cfg(test)]
mod region_tests;
pub mod spawner;
pub use spawner::{
    cat_spawner, natural_spawner, patrol_spawner, phantom_spawner, village_siege,
    wandering_trader_spawner,
};
pub mod stopwatches;
mod tick;

use crate::block::BlockEvent;
use crate::block::registry::BlockRegistry;
use crate::entity::player::Player;
use crate::entity::r#type::{
    load_entity_from_nbt, load_static_entity_from_nbt, self_and_passengers,
};
use crate::entity::{EntityBase, RemovalReason};
use crate::error::PumpkinError;
use crate::server::Server;
use arc_swap::ArcSwap;
use border::Worldborder;
use chunks::active_chunks::{ActiveChunkTracker, ActivePlayerArea, TickingChunks};
pub use explosion::{
    BlockInteraction, DefaultExplosionDamageCalculator, Explosion, ExplosionDamageCalculator,
    ExplosionInteraction, SimpleExplosionDamageCalculator,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::EntityType;
use pumpkin_data::entity::MobCategory;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::noise_settings::NoiseSettings;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CBlockEntityData, CGameEvent};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::random::get_seed;
use pumpkin_util::random::legacy_rand::LegacyRand;
use pumpkin_util::{
    Difficulty,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk::io::Dirtiable;
use pumpkin_world::chunk_system::ChunkPos;
use pumpkin_world::level::Level;
use pumpkin_world::tick::ActiveChunks;
use pumpkin_world::tick::{TickPriority, order};
use pumpkin_world::world::GetBlockError;
pub use pumpkin_world::{world::BlockFlags, world_info::LevelData};
use rand::seq::SliceRandom;
use rand::{RngExt, rng};
use scoreboard::Scoreboard;
use time::LevelTime;

pub mod block_placer;
pub mod border;
pub mod bossbar;
pub use bossbar::custom_bossbar;
pub mod end;
pub use end::{dragon_fight, end_podium};
pub mod environment;
mod players;
pub(crate) use players::player_touch::pickup_area;
mod player_tick;
pub(crate) use player_tick::PacketRegions;
pub mod scoreboard;

pub use environment::time::calculate_celestial_angle;
pub use environment::{EnvironmentAttributes, brightness, sleep_status, time, weather};
pub use pumpkin_data::environment_attribute::{Activity, MoonPhase};

use crate::world::natural_spawner::{SpawnState, spawn_for_chunk};
use crate::world::players::player_touch::{pickup_body, touch_entities};
use uuid::Uuid;
use weather::Weather;

pub(crate) const MAX_LIGHT_LEVEL: u8 = 15;
pub(crate) const POI_TYPE_TEST_INSTANCE: &str = "minecraft:test_instance";
const PRECIPITATION_CHANCE: i64 = 48;
pub const MOON_BRIGHTNESS_PER_PHASE: [f32; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

fn bedrock_chest_block_actor(state_id: BlockStateId, position: BlockPos) -> Option<NbtCompound> {
    crate::block::entities::chest_like_block_entity::build_chest_actor(position, state_id, None)
}

fn tick_entity(entity: &dyn EntityBase, server: &Server) {
    let base = entity.get_entity();
    base.tick_count.fetch_add(1, Relaxed);
    // Vanilla `rideTick`: a rider starts its tick without motion.
    if base.has_vehicle() {
        base.velocity.store(Vector3::default());
    }
    entity.tick(entity, server);
}

#[derive(Clone, Copy)]
enum EntityTurn<'a> {
    Region(&'a pumpkin_scheduler::RegionContext),
    Island(&'a pumpkin_scheduler::RegionContext),
}

impl EntityTurn<'_> {
    // Retry a retired route only if the callback never started. Retrying a callback error
    // could run the same turn twice.
    fn start<T>(
        self,
        world: &World,
        member: RegionMember,
        work: impl FnOnce() -> T,
    ) -> Result<Option<T>, pumpkin_scheduler::SchedulerError> {
        use pumpkin_scheduler::SchedulerError;
        let regions = world.regions();
        let Some(route) = regions.published_region_for_member(member) else {
            if regions.is_closed() {
                return Err(SchedulerError::Stopped);
            }
            if regions.needs_maintenance() || regions.published_region_for_member(member).is_some()
            {
                return Ok(None);
            }
            return Err(SchedulerError::InactiveRegionContext);
        };
        match self.run(route, work) {
            Err(SchedulerError::Stopped) if !regions.is_closed() && !regions.is_current(route) => {
                Ok(None)
            }
            Err(SchedulerError::RegionNotOwned { .. }) => Ok(None),
            result => result.map(Some),
        }
    }

    fn run<T>(
        self,
        route: pumpkin_scheduler::RegionRoute,
        work: impl FnOnce() -> T,
    ) -> Result<T, pumpkin_scheduler::SchedulerError> {
        match self {
            // The parent holds the execution permit until all disjoint islands join.
            // Waiting for it again from a Rayon worker would deadlock the join.
            Self::Island(context) if context.route() == route => Ok(context.with(work)),
            Self::Island(_) => {
                Err(pumpkin_scheduler::SchedulerError::RegionNotOwned { region: route.id })
            }
            Self::Region(context) => context.with_region(route, work),
        }
    }
}

fn tick_passengers(
    vehicle: &dyn EntityBase,
    ticking: &FxHashSet<i32>,
    chunks: &TickingChunks,
    server: &Server,
    context: Option<EntityTurn<'_>>,
) -> Result<(), pumpkin_scheduler::SchedulerError> {
    let base = vehicle.get_entity();
    let passengers = base
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for passenger in passengers {
        let rider = passenger.get_entity();
        if rider.is_removed()
            || rider
                .get_vehicle()
                .is_none_or(|current| current.get_entity().entity_id != base.entity_id)
        {
            continue;
        }
        let tick = || {
            if passenger.get_player().is_some() || chunks.has_separate_turn(&passenger) {
                // Riders with their own tick still need to follow the vehicle.
                crate::entity::position_rider(vehicle, passenger.as_ref());
            } else {
                let active = ticking.contains(&rider.entity_id);
                if active {
                    if let Some(selection) = &chunks.entities
                        && !selection.claim(&passenger)
                    {
                        return Ok(());
                    }
                    tick_entity(passenger.as_ref(), server);
                    if rider.is_removed() {
                        return Ok(());
                    }
                }
                crate::entity::ride_tick(passenger.as_ref());
                if !active {
                    // Keep positioning inactive riders without ticking their subtree.
                    crate::entity::ride_tick_riders(passenger.as_ref());
                    return Ok(());
                }
            }
            tick_passengers(passenger.as_ref(), ticking, chunks, server, context)
        };
        if let Some(context) = context {
            let world = rider.world.load_full();
            let regions = world.regions();
            if let Some(route) = regions.published_region_for_member(rider.region_member()) {
                context.run(route, tick)??;
            } else if let Some(route) = regions.region_for_member(rider.region_member())
                && Some(route) == regions.published_region_for_member(base.region_member())
            {
                // A trap can mount its skeleton before the horse moves. Update
                // the new rider's seat now, but leave its first tick to the next turn.
                context.run(route, || crate::entity::ride_tick(passenger.as_ref()))?;
            }
        } else {
            tick()?;
        }
    }
    Ok(())
}

use ringmap::RingSet;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

/// Work left after updating the set of chunks in simulation distance.
///
/// Changing that set can make generated entities and saved block entities
/// eligible to tick. Keep the affected positions until the world can acquire
/// their regions and finish activating the chunks.
struct ActiveChunkChanges {
    loaded_for_poi: FxHashSet<Vector2<i32>>,
    pending_generation: Vec<Arc<ChunkData>>,
    migrations: Vec<Vector2<i32>>,
    activated: usize,
    forced_chunks: FxHashSet<Vector2<i32>>,
    spawnable_chunks: Option<i32>,
}

enum Precipitation {
    /// Lightning rods and special spawners can reach outside the active chunks.
    Shared,
    Samples(Vec<BlockPos>),
    /// At high tick speeds, store one origin per chunk and sample while ticking it.
    Chunks(Vec<ChunkPos>),
}

/// The weather samples and spawning decisions for a set of active chunks.
///
/// The world uses these choices to find the regions it needs. Keep the same
/// samples if a worker has to wait for access. Sampling again could select
/// different positions outside the regions the worker acquired.
struct WeatherAndSpawning {
    active_chunks: TickingChunks,
    random_tick_speed: i64,
    precipitation: Precipitation,
    spawning_chunks: Vec<ChunkPos>,
    spawn_state: Arc<SpawnState>,
    spawn_list: Vec<&'static MobCategory>,
    special_spawns: Option<SpecialSpawners>,
}

/// Weather and spawning work that could not finish on the collecting worker.
///
/// Pass this to `World::finish_weather_and_spawning` to wait for the selected
/// regions, or for all regions when the effects can extend across the world.
enum PendingWeather {
    Shared(WeatherAndSpawning),
    Regions(WeatherAndSpawning, Vec<pumpkin_scheduler::RegionRoute>),
    Precipitation(
        WeatherAndSpawning,
        Vec<(Vec<pumpkin_scheduler::RegionRoute>, BlockPos)>,
    ),
}

impl WeatherAndSpawning {
    fn routes(&self, world: &World) -> Option<Vec<pumpkin_scheduler::RegionRoute>> {
        let samples = match &self.precipitation {
            Precipitation::Shared => return None,
            Precipitation::Chunks(chunks) => {
                return world
                    .regions()
                    .routes_for_chunks(chunks.iter().chain(&self.spawning_chunks).copied());
            }
            Precipitation::Samples(samples) => samples,
        };
        // A pack can wander into a neighboring chunk. Adjacent occupied
        // cells share a region, including the diagonals.
        world.regions().routes_for_chunks(
            samples
                .iter()
                .map(BlockPos::chunk_position)
                .chain(self.spawning_chunks.iter().copied()),
        )
    }

    fn precipitation_groups(
        &self,
        world: &World,
    ) -> Option<Vec<(Vec<pumpkin_scheduler::RegionRoute>, BlockPos)>> {
        use crate::plugin::block::{
            block_form::BlockFormEvent, cauldron_level_change::CauldronLevelChangeEvent,
        };

        let Precipitation::Samples(samples) = &self.precipitation else {
            return None;
        };
        if samples.is_empty() {
            return None;
        }
        // Plugins can observe the order of snow, ice and cauldron updates
        // across regions, including the resulting block and packet events.
        let server = world.server.upgrade()?;
        let plugins = &server.plugin_manager;
        if plugins.has_handlers::<BlockFormEvent>()
            || plugins.has_handlers::<CauldronLevelChangeEvent>()
            || entity_islands::plugins_observe_passive_block_writes(plugins)
            || entity_islands::plugins_observe_entity_ticks(plugins)
        {
            return None;
        }
        samples
            .iter()
            .map(|&pos| {
                let routes = world.regions().routes_for_chunks([pos.chunk_position()])?;
                Some((routes, pos))
            })
            .collect()
    }
}

/// Selects the spawners that run once per world tick. A region finishing
/// its chunk ticks late must not advance their timers a second time.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SpecialSpawners {
    spawn_enemies: bool,
    siege: Option<village_siege::SiegeTick>,
}

impl PumpkinError for GetBlockError {
    fn is_kick(&self) -> bool {
        false
    }

    fn severity(&self) -> tracing::Level {
        tracing::Level::WARN
    }

    fn client_kick_reason(&self) -> Option<String> {
        None
    }
}

/// Pumpkin's own world data, empty when missing or unreadable.
fn read_custom_data(level: &Level) -> NbtCompound {
    let path = level
        .level_folder
        .root_folder
        .join("pumpkin_custom_data.nbt");
    if let Ok(bytes) = std::fs::read(path)
        && let Ok(nbt) =
            pumpkin_nbt::Nbt::read_unnamed(&mut pumpkin_nbt::deserializer::NbtReadHelperJava::new(
                &mut std::io::Cursor::new(bytes),
            ))
    {
        nbt.root_tag
    } else {
        NbtCompound::new()
    }
}

type UnloadedEntities = (Vec<(ChunkPos, Arc<dyn EntityBase>)>, Arc<SpawnState>);

type PlayerRegistry = Vec<Arc<Player>>;
type PendingPairings = Option<Vec<Arc<entity_tracker::TrackedEntity>>>;

// The permit count must fit the u32 argument to try_acquire_many.
const TRANSFER_PERMITS: u32 = Semaphore::MAX_PERMITS as u32;

/// Holds the live gameplay state for one dimension.
///
/// Use [`Self::level`] to load or generate chunks. For a change to a block
/// outside a tick, obtain a [`WorldHandle`](region::WorldHandle) with
/// [`Self::handle`] and run the change at the block's position. The handle
/// looks up the region when the request runs, so it remains useful across
/// changes to the region map.
///
/// An entity can change worlds. For work that follows an entity through a
/// portal, look up its current world again before acting on it.
#[repr(C)]
pub struct World {
    /// Identifies this world across references held by the server and its entities.
    pub uuid: Uuid,
    /// The underlying level, responsible for chunk management and terrain generation.
    pub level: Arc<Level>,
    pub level_info: Arc<ArcSwap<LevelData>>,
    pub(crate) metadata_save: Arc<std::sync::Mutex<()>>,
    /// Players in this world. Use [`Self::get_player_by_uuid`] to look up one player.
    pub players: ArcSwap<Vec<Arc<Player>>>,
    /// Players watching the end credits after leaving this world through the End's exit
    /// portal. Like vanilla `removePlayerImmediately` they are out of the level (not
    /// ticked, tracked or counted here) but still online, so the server finds them.
    pub players_in_credits: ArcSwap<Vec<Arc<Player>>>,
    /// Non-player entities in tick order. [`Self::get_entity_by_id`] searches both lists.
    pub entities: entities::EntityRegistry,
    pub(crate) entity_index: Arc<EntityIndex>,
    /// Keeps entity registration and region membership updates in sync.
    entity_registration: std::sync::Mutex<()>,
    generated_spawns: GeneratedSpawns,
    island_schedule: std::sync::Mutex<entity_islands::Schedule>,
    pub(crate) random: std::sync::Mutex<LegacyRand>,
    /// The server's scoreboard. Every world shares it, as vanilla's `ServerLevel.getScoreboard`
    /// returns the server's.
    pub scoreboard: Arc<std::sync::Mutex<Scoreboard>>,
    pub(crate) scoreboard_has_teams: Arc<std::sync::atomic::AtomicBool>,
    /// Low word holds the live maximum. During a rescan the high word tracks
    /// concurrent reports, including those below the old maximum.
    max_navigation_path_reach: std::sync::atomic::AtomicU64,
    /// Cached per-tick flags for fast island planning without locking `portal_poi` / `raids`.
    has_any_poi_cached: std::sync::atomic::AtomicBool,
    has_any_raid_cached: std::sync::atomic::AtomicBool,
    any_player_hero_of_village_cached: std::sync::atomic::AtomicBool,
    any_trading_or_sleeping_villager_cached: std::sync::atomic::AtomicBool,
    /// The world's worldborder, defining the playable area and controlling its expansion or contraction.
    pub worldborder: std::sync::Mutex<Worldborder>,
    /// The world's time, including counting ticks for weather, time cycles, and statistics.
    pub level_time: std::sync::Mutex<LevelTime>,
    /// The type of dimension the world is in.
    pub dimension: Dimension,
    pub sea_level: i32,
    pub min_y: i32,
    /// The world's weather, including rain and thunder levels.
    pub weather: std::sync::Mutex<Weather>,
    weather_packet_queue: environment::PacketQueue<CGameEvent>,
    clock_packet_queue: environment::PacketQueue<LevelTime>,
    sleep_status: std::sync::Mutex<sleep_status::SleepStatus>,
    scoreboard_save: std::sync::Mutex<()>,
    /// Block Behaviour
    pub block_registry: Arc<BlockRegistry>,
    pub server: Weak<Server>,
    /// Events run in the order they were queued within a region. Identical
    /// events coalesce until their handler runs.
    synced_block_event_queue: std::sync::Mutex<RingSet<BlockEvent, FxBuildHasher>>,
    /// A map of unsent block changes, keyed by block position.
    unsent_block_changes: std::sync::Mutex<FxHashMap<BlockPos, BlockStateId>>,
    spawning_chunks: std::sync::Mutex<Vec<(Vector2<i32>, Arc<ChunkData>)>>,
    block_change_buffer: std::sync::Mutex<Vec<(BlockPos, BlockStateId)>>,
    /// Persisted vanilla POI storage for portals, test controllers, and other block POIs.
    pub portal_poi: std::sync::Mutex<portal::PortalPoiStorage>,
    pending_portal_teleports:
        crossbeam::queue::SegQueue<portal::teleport_queue::PendingPortalTeleport>,
    portal_tickets: std::sync::Mutex<FxHashMap<Vector2<i32>, i64>>,
    pending_mounts: crossbeam::queue::SegQueue<(i32, i32)>,
    poi_chunk_receiver: Receiver<(ChunkPos, Weak<ChunkData>)>,
    pending_poi_scans: crossbeam::queue::SegQueue<(ChunkPos, Weak<ChunkData>)>,
    /// Villager job sites and their current owners.
    pub wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner,
    pub patrol_spawner: patrol_spawner::PatrolSpawner,
    pub phantom_spawner: phantom_spawner::PhantomSpawner,
    pub cat_spawner: cat_spawner::CatSpawner,
    pub village_siege: village_siege::VillageSiege,
    /// Active raids in this world.
    pub raids: std::sync::Mutex<raid::Raids>,
    /// Serializes `World::tick`'s `std::mem::take` window against `save_dimension_data` snapshots,
    /// `activate_entity_chunk` raider restoration, and active raid chunk retention.
    pub(crate) raids_tick_lock: std::sync::Mutex<()>,
    /// Serializes `save_dimension_data` snapshot capture and disk replacement so concurrent saves
    /// cannot rename an older snapshot over a newer one.
    dimension_data_save_lock: Arc<tokio::sync::Mutex<()>>,
    /// Chunks whose portal records were rebuilt this session. Locked while an exit portal is
    /// found or created, so entities entering together share a new one.
    portal_checked_chunks: tokio::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// End Dragon fight manager (only present in `THE_END` dimension).
    pub dragon_fight: Option<std::sync::Mutex<dragon_fight::DragonFight>>,
    pub spawn_state: ArcSwap<SpawnState>,
    natural_spawn_chunk_cache: std::sync::Mutex<NaturalSpawnChunkCache>,
    /// Chunks within simulation distance and chunks forced to stay active.
    /// Check that a chunk has finished loading before using its data.
    pub active_chunks: RwLock<Arc<ActiveChunks>>,
    pub(crate) navigation_change_sequence: std::sync::atomic::AtomicU64,
    /// Entities spawned by ticking entities, with their sequential order.
    tick_spawns: std::sync::Mutex<Vec<(u64, i32)>>,
    has_tick_spawns: std::sync::atomic::AtomicBool,
    active_chunk_tracker: std::sync::Mutex<ActiveChunkTracker>,
    pending_forced_entity_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    pending_entity_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    pub forced_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// `GameTest` force leases, separate from persistent `/forceload` chunks.
    pub(crate) game_test_forced_chunks: std::sync::Mutex<FxHashMap<Vector2<i32>, usize>>,
    /// Mode changes temporarily replace the block entity, so the edit lock must outlive it.
    pub(crate) command_block_edit_lock: std::sync::Mutex<()>,
    /// Block entities indexed by chunk, so ticking only visits the currently
    /// active chunks instead of scanning every loaded block entity each tick.
    pub block_entities:
        DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
    /// Subset of `block_entities` where `BlockEntity::is_ticking()` is true.
    ticking_block_entities:
        DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
    /// Chunk queues hold only positions whose block entities changed.
    changed_block_entities: ChangeQueues,
    pending_activation: crossbeam::queue::SegQueue<ChunkPos>,
    /// Players waiting for terrain under their existing chunk tickets.
    waiting_for_terrain: DashMap<ChunkPos, FxHashMap<Uuid, Weak<Player>>>,
    /// Moving blocks, for their tick order and collisions.
    pub(crate) moving_blocks: redstone::moving_blocks::MovingBlocks,
    pending_block_entity_migrations: crossbeam::queue::SegQueue<Vector2<i32>>,
    generation_retries: crossbeam::queue::SegQueue<ChunkPos>,
    /// Persistent custom data for the world (matching Bukkit's `PersistentDataHolder`)
    pub custom_data: std::sync::Mutex<NbtCompound>,
    /// Persistent custom data for block entities at specific positions
    pub custom_block_entity_data: DashMap<BlockPos, NbtCompound, FxBuildHasher>,
    pub(crate) encoded_chunk_cache: crate::net::chunk_sender::ChunkEncodeCache,
    /// Entity tracker responsible for tracking entity visibility and sending delta/status packets to watchers.
    pub entity_tracker: entity_tracker::EntityTracker,
    entity_regions: std::sync::Mutex<Option<Arc<tick::EntityRegions>>>,
    turn: tokio::sync::Mutex<crate::server::tick_task::TickTask>,
    regional_ticks: tokio::sync::Mutex<tick::RegionalTicks>,
    transfers: Arc<Semaphore>,
    close_result: std::sync::OnceLock<shutdown::CloseResult>,
    chunk_tick_batches: DashMap<Option<pumpkin_scheduler::RegionRoute>, tick::ChunkTickBatch>,
}

impl PartialEq for World {
    fn eq(&self, other: &Self) -> bool {
        self.uuid == other.uuid
    }
}

impl Eq for World {}

pub(crate) enum BlockEntityLookup {
    Unloaded,
    Loaded(Option<Arc<dyn BlockEntity>>),
}

impl World {
    /// Returns a handle for scheduling work at a block position.
    ///
    /// Keep the handle between calls. Each [`run_at`](region::WorldHandle::run_at)
    /// call acquires the region that currently contains the position.
    #[must_use]
    pub fn handle(self: &Arc<Self>) -> region::WorldHandle {
        region::WorldHandle::new(self.clone())
    }

    /// Returns the directory that maps chunks, entities, and players to regions.
    /// Looking up a region does not reserve it for the caller.
    #[must_use]
    pub fn regions(&self) -> &RegionDirectory {
        self.level.regions()
    }

    pub(crate) async fn maintain_regions(&self) -> Result<(), pumpkin_scheduler::SchedulerError> {
        self.level.maintain_regions().await
    }

    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "world initialization keeps its state fields together"
    )]
    pub fn load(
        level: Arc<Level>,
        level_info: Arc<ArcSwap<LevelData>>,
        dimension: Dimension,
        block_registry: Arc<BlockRegistry>,
        server: Weak<Server>,
    ) -> Self {
        // TODO
        let generation_settings = NoiseSettings::from_dimension(&dimension);
        let level_time = LevelTime::for_dimension(&dimension, &level_info.load());

        // POI regions are loaded from disk when queried.
        let folder = &level.level_folder;
        let portal_poi = portal::PortalPoiStorage::new(folder.poi_folder.clone());
        let poi_chunk_receiver = level.chunk_listener.add_global_chunk_listener();
        let custom_data = read_custom_data(&level);

        let scoreboard = server.upgrade().map_or_else(Arc::default, |server| {
            let _ = level.rt_handle.set(server.runtime.clone());
            server.scoreboard.clone()
        });

        let dimension_folder = &folder.dim_folder;
        let dragon_fight = dragon_fight::DragonFight::for_dimension(&level, &dimension);
        let forced_chunks: FxHashSet<_> =
            read_forced_chunks(dimension_folder).into_iter().collect();
        let raids = raid::Raids::from_save_data(read_raids(dimension_folder));
        let mut chunk_loading = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &pos in &forced_chunks {
            chunk_loading.add_force_ticket(pos);
        }
        chunk_loading.send_change();
        drop(chunk_loading);

        let scoreboard_has_teams = scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .has_teams_flag();
        let has_any_poi = portal_poi.has_any_poi();
        let has_any_raid = !raids.raid_map.is_empty();

        Self {
            uuid: Uuid::new_v4(),
            entity_index: Arc::new(EntityIndex::new(level.regions().clone())),
            level,
            level_info,
            metadata_save: Arc::default(),
            players: ArcSwap::new(Arc::new(Vec::new())),
            players_in_credits: ArcSwap::new(Arc::new(Vec::new())),
            entities: entities::EntityRegistry::default(),
            entity_registration: std::sync::Mutex::new(()),
            generated_spawns: GeneratedSpawns::default(),
            island_schedule: std::sync::Mutex::default(),
            random: std::sync::Mutex::new(LegacyRand::from_seed(get_seed())),
            scoreboard,
            scoreboard_has_teams,
            max_navigation_path_reach: std::sync::atomic::AtomicU64::new(0),
            has_any_poi_cached: std::sync::atomic::AtomicBool::new(has_any_poi),
            has_any_raid_cached: std::sync::atomic::AtomicBool::new(has_any_raid),
            any_player_hero_of_village_cached: std::sync::atomic::AtomicBool::new(true),
            any_trading_or_sleeping_villager_cached: std::sync::atomic::AtomicBool::new(true),
            worldborder: std::sync::Mutex::new(Worldborder::new(
                0.0,
                0.0,
                5.999_996_8E7,
                0,
                5,
                300,
            )),
            level_time: std::sync::Mutex::new(level_time),
            dimension,
            weather: std::sync::Mutex::new(Weather::new()),
            weather_packet_queue: environment::PacketQueue::default(),
            clock_packet_queue: environment::PacketQueue::default(),
            sleep_status: std::sync::Mutex::new(sleep_status::SleepStatus::default()),
            scoreboard_save: std::sync::Mutex::default(),
            block_registry,
            sea_level: generation_settings.sea_level,
            min_y: i32::from(generation_settings.shape.min_y),
            synced_block_event_queue: std::sync::Mutex::new(RingSet::default()),
            unsent_block_changes: std::sync::Mutex::new(FxHashMap::default()),
            block_change_buffer: std::sync::Mutex::new(Vec::new()),
            spawning_chunks: std::sync::Mutex::new(Vec::new()),
            portal_poi: std::sync::Mutex::new(portal_poi),
            pending_portal_teleports: crossbeam::queue::SegQueue::new(),
            portal_tickets: std::sync::Mutex::default(),
            pending_mounts: crossbeam::queue::SegQueue::new(),
            poi_chunk_receiver,
            pending_poi_scans: crossbeam::queue::SegQueue::new(),
            wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner::default(),
            patrol_spawner: patrol_spawner::PatrolSpawner::default(),
            phantom_spawner: phantom_spawner::PhantomSpawner::default(),
            cat_spawner: cat_spawner::CatSpawner::default(),
            village_siege: village_siege::VillageSiege::default(),
            raids: std::sync::Mutex::new(raids),
            raids_tick_lock: std::sync::Mutex::new(()),
            dimension_data_save_lock: Arc::default(),
            portal_checked_chunks: tokio::sync::Mutex::default(),
            dragon_fight,
            spawn_state: ArcSwap::new(Arc::new(SpawnState::empty())),
            natural_spawn_chunk_cache: std::sync::Mutex::new(NaturalSpawnChunkCache::default()),
            active_chunks: RwLock::new(Arc::default()),
            navigation_change_sequence: std::sync::atomic::AtomicU64::new(0),
            tick_spawns: std::sync::Mutex::new(Vec::new()),
            has_tick_spawns: std::sync::atomic::AtomicBool::new(false),
            active_chunk_tracker: std::sync::Mutex::new(ActiveChunkTracker::default()),
            pending_forced_entity_chunks: std::sync::Mutex::new(FxHashSet::default()),
            pending_entity_chunks: std::sync::Mutex::new(FxHashSet::default()),
            forced_chunks: std::sync::Mutex::new(forced_chunks),
            game_test_forced_chunks: std::sync::Mutex::new(FxHashMap::default()),
            server,
            command_block_edit_lock: std::sync::Mutex::new(()),
            block_entities: DashMap::default(),
            ticking_block_entities: DashMap::default(),
            changed_block_entities: ChangeQueues::default(),
            pending_activation: crossbeam::queue::SegQueue::new(),
            waiting_for_terrain: DashMap::new(),
            moving_blocks: redstone::moving_blocks::MovingBlocks::default(),
            pending_block_entity_migrations: crossbeam::queue::SegQueue::new(),
            generation_retries: crossbeam::queue::SegQueue::new(),
            custom_data: std::sync::Mutex::new(custom_data),
            custom_block_entity_data: DashMap::default(),
            encoded_chunk_cache: crate::net::chunk_sender::ChunkEncodeCache::default(),
            entity_tracker: entity_tracker::EntityTracker::new(),
            entity_regions: std::sync::Mutex::default(),
            chunk_tick_batches: DashMap::new(),
            transfers: Arc::new(Semaphore::new(TRANSFER_PERMITS as usize)),
            close_result: std::sync::OnceLock::new(),
            turn: tokio::sync::Mutex::default(),
            regional_ticks: tokio::sync::Mutex::default(),
        }
    }

    pub fn update_active_chunks(self: &Arc<Self>) {
        let changes = self.collect_active_chunk_changes();
        self.apply_active_chunk_changes(changes);
    }

    fn all_forced_chunks(&self) -> FxHashSet<ChunkPos> {
        let mut forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.collect_portal_chunks(&mut forced_chunks);
        forced_chunks.extend(
            self.game_test_forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .copied(),
        );
        if let Some(fight) = &self.dragon_fight {
            let fight = fight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if fight.has_players() {
                forced_chunks.extend(fight.arena_chunks());
            }
        }
        forced_chunks
    }

    fn collect_active_chunk_changes(&self) -> ActiveChunkChanges {
        let sim_dist = self.server.upgrade().map_or(16, |s| {
            s.advanced_config.networking.java.simulation_distance.get()
        }) as i32;
        let players = self.players.load();
        let forced_chunks = self.all_forced_chunks();
        let mut tracker = self
            .active_chunk_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active_chunks = self
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut newly_active = Vec::new();
        let mut migrations = Vec::new();
        let mut loaded_for_poi = FxHashSet::default();
        let mut current_players = FxHashSet::default();

        let spectators_generate_chunks =
            self.level_info.load().game_rules.spectators_generate_chunks;

        for player in players.iter() {
            if player.is_spectator() && !spectators_generate_chunks {
                continue;
            }
            let id = player.gameprofile.id;
            current_players.insert(id);
            let area = ActivePlayerArea {
                center: player.get_entity().chunk_pos.load(),
                simulation_distance: sim_dist,
            };
            // Keep the published chunk set while the player's coverage is unchanged.
            if tracker.players.get(&id) != Some(&area) {
                tracker.update_player(
                    id,
                    area,
                    Arc::make_mut(&mut active_chunks),
                    &mut newly_active,
                );
            }
        }
        let removed_players: Vec<_> = tracker
            .players
            .keys()
            .filter(|id| !current_players.contains(id))
            .copied()
            .collect();
        for id in removed_players {
            tracker.remove_player(id, Arc::make_mut(&mut active_chunks));
        }
        if tracker.forced_chunks != forced_chunks {
            tracker.sync_forced_chunks(
                &forced_chunks,
                Arc::make_mut(&mut active_chunks),
                &mut newly_active,
            );
        }

        if let Some(active) = Arc::get_mut(&mut active_chunks) {
            active.index_tick_order();
        }

        while let Some(pos) = self.pending_activation.pop() {
            newly_active.push(pos);
        }
        // An active position can unload and reload between drains. Deduplicate only
        // within this pass so the replacement chunk gets its own migration.
        for change in self.level.loaded_chunk_changes() {
            if let pumpkin_world::level::LoadedChunkChange::Loaded(pos) = change {
                newly_active.push(pos);
            }
        }
        for pos in newly_active {
            if loaded_for_poi.insert(pos)
                && active_chunks.contains(&pos)
                && self.level.is_chunk_loaded(&pos)
            {
                migrations.push(pos);
            }
        }
        let activated = migrations.len();
        self.collect_pending_block_entity_migrations(&active_chunks, &mut migrations);
        drop(active_chunks);
        drop(tracker);
        let spawn_mobs = self.level_info.load().game_rules.spawn_mobs;
        let spawnable_chunks = spawn_mobs.then(|| {
            self.count_natural_spawn_chunks(
                players
                    .iter()
                    .filter(|player| spectators_generate_chunks || !player.is_spectator())
                    .map(|player| player.get_entity().chunk_pos.load()),
            )
        });
        ActiveChunkChanges {
            pending_generation: self.pending_generation_chunks(loaded_for_poi.iter().copied()),
            loaded_for_poi,
            migrations,
            activated,
            forced_chunks,
            spawnable_chunks,
        }
    }

    fn collect_pending_block_entity_migrations(
        &self,
        active_chunks: &ActiveChunks,
        migrations: &mut Vec<Vector2<i32>>,
    ) {
        let mut pending_migrations = FxHashSet::default();
        while let Some(pos) = self.pending_block_entity_migrations.pop() {
            pending_migrations.insert(pos);
        }
        for pos in pending_migrations {
            if active_chunks.contains(&pos) && self.level.is_chunk_loaded(&pos) {
                migrations.push(pos);
            }
        }
    }

    fn recover_generated_hearts(self: &Arc<Self>, pos: ChunkPos) {
        let Some((scheduled, unchecked)) = self.level.read_chunk_sync(&pos, |chunk| {
            crate::block::entities::creaking_heart::recover_generated_hearts(chunk)
        }) else {
            return;
        };
        if scheduled {
            self.level.track_scheduled_chunk(pos);
        }
        // A chunk can unload after the scheduler drained its check but before dispatch.
        for heart in unchecked {
            crate::block::blocks::creaking_heart::CreakingHeartBlock::restore_support_check(
                self, heart,
            );
        }
    }

    fn apply_active_chunk_changes(self: &Arc<Self>, changes: ActiveChunkChanges) {
        let ActiveChunkChanges {
            loaded_for_poi,
            pending_generation,
            migrations,
            activated,
            forced_chunks,
            spawnable_chunks,
        } = changes;
        for pos in loaded_for_poi {
            self.index_test_instance_pois(pos);
            self.restore_moving_blocks(pos);
            self.activate_generated_entities(pos);
        }
        for &pos in migrations.iter().take(activated) {
            self.recover_generated_hearts(pos);
        }
        for pos in migrations {
            self.migrate_pending_block_entities(pos);
        }

        self.finish_generated_blocks(pending_generation);
        for pos in forced_chunks {
            if !self.level.is_chunk_loaded(&pos)
                || self
                    .level
                    .read_entity_chunk_sync(&pos, |chunk| chunk.live.load(Ordering::Acquire))
                    .unwrap_or(false)
            {
                continue;
            }
            let mut pending = self
                .pending_forced_entity_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !pending.insert(pos) {
                continue;
            }
            drop(pending);
            let world = self.clone();
            if !self.level.spawn_detached(async move {
                // Refused reads can recur on every tick, as in `request_entity_chunk`.
                let chunk = world.level.get_entity_chunk(pos).await;
                let result = world
                    .run_chunk_job(pos, move |world| {
                        let still_forced = world
                            .forced_chunks
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains(&pos)
                            || world
                                .game_test_forced_chunks
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .contains_key(&pos)
                            || world.has_portal_ticket(pos)
                            || world.dragon_fight.as_ref().is_some_and(|fight| {
                                let fight = fight
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                fight.has_players()
                                    && fight.arena_chunks().any(|chunk| chunk == pos)
                            });
                        if still_forced && world.level.is_chunk_loaded(&pos) {
                            world.activate_entity_chunk(&chunk);
                        }
                    })
                    .await;
                if let Err(error) = result
                    && !error.is_owner_unavailable()
                {
                    warn!("Failed to activate forced entity chunk {pos:?}: {error}");
                }
                world
                    .pending_forced_entity_chunks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&pos);
            }) {
                self.pending_forced_entity_chunks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&pos);
            }
        }

        if let Some(spawnable_chunks) = spawnable_chunks {
            self.refresh_spawn_state(|| SpawnState::new(spawnable_chunks, &self.entities, self));
        } else {
            self.spawn_state.store(Arc::new(SpawnState::empty()));
        }
    }

    fn refresh_spawn_state(&self, count: impl Fn() -> SpawnState) {
        // Only repeat the scan under the registration lock if the roster changed.
        let entities = self.entities.load_full();
        let mut state = Arc::new(count());
        let registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Arc::ptr_eq(&entities, &self.entities.load()) {
            state = Arc::new(count());
        }
        let previous = self.spawn_state.swap(state);
        drop(registration);
        drop(previous);
    }

    #[must_use]
    pub(crate) fn navigation_path_reach(end: BlockPos, pos: Vector3<f64>, nodes: u32) -> u32 {
        let dist = end.0.to_f64().squared_distance_to_vec(&pos).sqrt();
        ((dist * 0.5 + f64::from(nodes)).ceil() as u32).saturating_add(2)
    }

    #[must_use]
    fn current_navigation_path_reach(&self) -> u32 {
        self.max_navigation_path_reach.load(Ordering::Acquire) as u32
    }

    pub(crate) fn record_navigation_path_reach(&self, reach: u32) {
        let _ = self.max_navigation_path_reach.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |current| {
                let live = current as u32;
                let scanning = (current >> 32) as u32;
                if reach <= live && (scanning == 0 || reach <= scanning) {
                    return None;
                }
                let during_scan = if scanning == 0 {
                    0
                } else {
                    scanning.max(reach)
                };
                Some((u64::from(during_scan) << 32) | u64::from(live.max(reach)))
            },
        );
    }

    fn recompute_navigation_path_reach(&self, reaches: impl FnOnce() -> u32) {
        // Every installed path has at least two blocks of padding, so one marks an empty scan.
        self.max_navigation_path_reach
            .fetch_or(1 << 32, Ordering::AcqRel);
        let scanned = reaches();
        self.max_navigation_path_reach
            .update(Ordering::AcqRel, Ordering::Acquire, |current| {
                let concurrent = (current >> 32) as u32;
                u64::from(if concurrent == 1 {
                    scanned
                } else {
                    scanned.max(concurrent)
                })
            });
    }

    #[must_use]
    pub(crate) fn has_any_poi_cached(&self) -> bool {
        self.has_any_poi_cached.load(Ordering::Acquire)
    }

    pub(crate) fn mark_poi_active(&self) {
        self.has_any_poi_cached.store(true, Ordering::Release);
    }

    #[must_use]
    pub(crate) fn has_any_raid_cached(&self) -> bool {
        self.has_any_raid_cached.load(Ordering::Acquire)
    }

    pub(crate) fn mark_raid_active(&self) {
        self.has_any_raid_cached.store(true, Ordering::Release);
    }

    #[must_use]
    pub(crate) fn any_player_hero_of_village_cached(&self) -> bool {
        self.any_player_hero_of_village_cached
            .load(Ordering::Acquire)
    }

    pub(crate) fn mark_hero_of_village_active(&self) {
        self.any_player_hero_of_village_cached
            .store(true, Ordering::Release);
    }

    #[must_use]
    pub(crate) fn any_trading_or_sleeping_villager_cached(&self) -> bool {
        self.any_trading_or_sleeping_villager_cached
            .load(Ordering::Acquire)
    }

    pub(crate) fn mark_trading_or_sleeping_villager_active(&self) {
        self.any_trading_or_sleeping_villager_cached
            .store(true, Ordering::Release);
    }

    fn refresh_island_world_caches(&self, entities: &[Arc<dyn EntityBase>]) {
        let has_poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .has_any_poi();
        self.has_any_poi_cached.store(has_poi, Ordering::Release);
        let has_raid = !self
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raid_map
            .is_empty();
        self.has_any_raid_cached.store(has_raid, Ordering::Release);
        let all_players = self.players.load();
        let any_hero = all_players.iter().any(|player| {
            player
                .living_entity
                .has_effect(&pumpkin_data::effect::StatusEffect::HERO_OF_THE_VILLAGE)
        });
        self.any_player_hero_of_village_cached
            .store(any_hero, Ordering::Release);
        let any_busy_villager = !has_poi
            && entities.iter().any(|entity| {
                entity.get_entity().entity_type == &EntityType::VILLAGER
                    && entity
                        .cast_any()
                        .downcast_ref::<crate::entity::passive::villager::VillagerEntity>()
                        .is_some_and(|villager| {
                            villager.is_trading.load(Ordering::Relaxed) || villager.is_sleeping()
                        })
            });
        self.any_trading_or_sleeping_villager_cached
            .store(any_busy_villager, Ordering::Release);
    }

    fn count_natural_spawn_chunks(&self, player_chunks: impl Iterator<Item = Vector2<i32>>) -> i32 {
        self.natural_spawn_chunk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count(player_chunks.collect())
    }

    fn serialize_block_entity_nbt(&self, block_entity: &dyn BlockEntity) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        block_entity.write_internal(&mut nbt);
        if let Some(custom_data) = self
            .custom_block_entity_data
            .get(&block_entity.get_position())
            && !custom_data.is_empty()
        {
            nbt.put_compound("PumpkinCustomData", custom_data.clone());
        }
        nbt
    }

    fn write_block_entities_to_chunk(
        &self,
        chunk: &ChunkData,
        block_entities: &[impl AsRef<dyn BlockEntity>],
    ) {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let _saving = BlockEntitySave::start(chunk);
        loop {
            let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
            let is_live = |live: &FxHashMap<BlockPos, Arc<dyn BlockEntity>>,
                           pos: &BlockPos,
                           entity: &dyn BlockEntity| {
                live.get(pos)
                    .is_some_and(|current| std::ptr::addr_eq(current.as_ref(), entity))
            };
            let mut serialized: Vec<_> = {
                let Some(live) = self.block_entities.get(&chunk_pos) else {
                    return;
                };
                block_entities
                    .iter()
                    .map(|entity| (entity.as_ref().get_position(), entity.as_ref()))
                    .filter(|(pos, entity)| is_live(&live, pos, *entity))
                    // Clear dirty before reading live state so a concurrent mutation isn't lost,
                    // but only while the entity is in this world: another one may own it by now.
                    .inspect(|(_, entity)| entity.clear_dirty())
                    .map(|(pos, entity)| (pos, entity, NbtCompound::new()))
                    .collect()
            };
            for (_, entity, nbt) in &mut serialized {
                *nbt = self.serialize_block_entity_nbt(*entity);
            }
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // NBT takes live entity locks. Retry outside the pending map lock if another
            // writer published a snapshot while we were reading the live state.
            if chunk.block_entity_snapshot_revision.load(Ordering::Relaxed) != revision {
                continue;
            }
            let Some(live) = self.block_entities.get(&chunk_pos) else {
                return;
            };
            serialized.retain(|(pos, entity, _)| is_live(&live, pos, *entity));
            if serialized.is_empty() {
                return;
            }
            pending.extend(serialized.into_iter().map(|(pos, _, nbt)| (pos, nbt)));
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            chunk.mark_dirty(true);
            break;
        }
    }

    fn sync_block_entities_to_chunk(&self, chunk: &ChunkData, remove_from_world: bool) {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let mut block_entities: Vec<Arc<dyn BlockEntity>> = {
            let Some(chunk_block_entities) = self.block_entities.get(&chunk_pos) else {
                return;
            };
            chunk_block_entities.values().cloned().collect()
        };
        if block_entities.is_empty() {
            return;
        }

        let needs_sync = chunk.is_dirty() || {
            let pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            block_entities.iter().any(|be| {
                let pos = be.get_position();
                pending.get(&pos).is_none_or(|saved| {
                    be.has_unsaved_changes(saved) || {
                        let saved_custom_data = saved
                            .get_compound("PumpkinCustomData")
                            .or_else(|| saved.get_compound("BukkitValues"))
                            .filter(|data| !data.is_empty());
                        let custom_data = self.custom_block_entity_data.get(&pos);
                        custom_data.as_deref().filter(|data| !data.is_empty()) != saved_custom_data
                    }
                })
            })
        }
        // Another save may have cleared the flags and drops its NBT if the entities are removed
        // below. Checked after the flags, because it registers before it clears them.
        || chunk.block_entity_saves_in_flight.load(Ordering::Acquire) != 0;
        if needs_sync {
            self.write_block_entities_to_chunk(chunk, &block_entities);
        }
        if remove_from_world {
            // TODO: a change since the check above is lost. Vanilla `ChunkMap.scheduleUnload` saves
            // and unloads in one server thread task; here removal has to block changes first.
            if let Some(mut live) = self.block_entities.get_mut(&chunk_pos) {
                // A clean unload also makes saved listeners eligible for promotion again.
                chunk
                    .block_entity_snapshot_revision
                    .fetch_add(1, Ordering::Release);
                block_entities.retain(|entity| {
                    let pos = entity.get_position();
                    if !live
                        .get(&pos)
                        .is_some_and(|current| Arc::ptr_eq(current, entity))
                    {
                        return false;
                    }
                    live.remove(&pos);
                    if MovingBlocks::is_moving_block(entity.as_ref()) {
                        self.moving_blocks.untrack(&pos);
                    }
                    if entity.is_ticking() {
                        self.untrack_ticking_block_entity(chunk_pos, &pos);
                    }
                    true
                });
                drop(live);
                for entity in block_entities {
                    entity.set_removed(self);
                }
            }
            self.remove_empty_block_entity_chunk(chunk_pos);
        }
    }

    /// Serializes the live block entities of a chunk back into that chunk's block
    /// entity data. The live map is the source of truth while a chunk is loaded -
    /// `get_block_entity` takes the saved NBT out of the chunk when it wakes an
    /// entity up - so this has to run before the chunk is dropped, or everything
    /// the entity did since it was loaded is lost.
    fn save_block_entities(&self, chunk_pos: Vector2<i32>) {
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            self.sync_block_entities_to_chunk(chunk, false);
        });
    }

    fn tickable_entities(
        &self,
        entities: &[Arc<dyn EntityBase>],
        active_chunks: &TickingChunks,
    ) -> Vec<(usize, ChunkPos)> {
        entities
            .par_iter()
            .enumerate()
            .filter_map(|(index, entity)| {
                let base = entity.get_entity();
                let chunk = base.chunk_pos.load();
                let origin = active_chunks.selected_chunk(entity, chunk)?;
                if active_chunks.area.contains(&origin) && self.level.is_chunk_loaded(&chunk) {
                    return Some((index, chunk));
                }

                // A region still finishing its previous tick keeps its tickets.
                if (!self.level.is_chunk_loaded(&chunk)
                    || !self
                        .active_chunks
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains(&chunk))
                    && let Some(mob) = entity.get_mob()
                    && Arc::ptr_eq(&base.world.load().level, &self.level)
                {
                    mob.release_chunk_tickets();
                }
                None
            })
            .collect()
    }

    fn ring_moving_blocks(&self, active: &TickingChunks) -> Vec<BlockPos> {
        // Clean the shared index once before distributing pistons across regions.
        self.moving_blocks.prune_unloaded(self);
        self.moving_blocks.in_chunks(|pos| {
            active.includes(pos)
                && !active.area.contains(&pos)
                && active.area.in_block_ticking_range(pos)
        })
    }

    /// Block events also start pistons one chunk beyond entity ticking range.
    // TODO: vanilla also ticks other block entities in the ring.
    fn block_entities_to_tick(
        self: &Arc<Self>,
        active: &TickingChunks,
    ) -> Vec<Arc<dyn BlockEntity>> {
        let mut block_entities = Self::active_block_entities(&self.ticking_block_entities, active);
        block_entities.extend(
            self.ring_moving_blocks(active)
                .iter()
                .filter_map(|pos| self.get_live_block_entity(pos))
                .filter(|be| MovingBlocks::is_moving_block(be.as_ref())),
        );
        self.retain_ready_block_entities(&mut block_entities);
        block_entities
    }

    fn retain_ready_block_entities(
        self: &Arc<Self>,
        block_entities: &mut Vec<Arc<dyn BlockEntity>>,
    ) {
        // Moving pistons must see saved entities before their first collision pass.
        if !self.moving_blocks.is_empty() {
            block_entities.retain(|entity| {
                if !MovingBlocks::is_moving_block(entity.as_ref()) {
                    return true;
                }
                let chunk = entity.get_position().chunk_position();
                if self.level.are_entities_loaded(chunk) {
                    return true;
                }
                self.request_entity_chunk(chunk);
                false
            });
        }
    }

    pub fn tick_environment(self: &Arc<Self>) {
        if self.advance_environment() {
            self.skip_night_if_ready();
        }
    }

    fn advance_environment(self: &Arc<Self>) -> bool {
        let state = self.level.coordinate_world_sync(|| {
            let mut level_time = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let advance_time = self.level_info.load().game_rules.advance_time;
            // Vanilla `ServerLevel.tickTime`. Periodic `CUpdateTime` is
            // `forceGameTimeSynchronization` in `Server::tick_worlds`, *before*
            // this increment.
            level_time.tick(advance_time);

            level_time.world_age
        });
        let Ok(world_age) = state else { return false };
        // Auto-save logic
        if world_age % 100 == 0 {
            if self.current_navigation_path_reach() > 64 {
                self.recompute_navigation_path_reach(|| {
                    self.entities
                        .load()
                        .iter()
                        .filter_map(|entity| {
                            let base = entity.get_entity();
                            let (end, nodes) = base.active_path_end.load()?;
                            Some(Self::navigation_path_reach(end, base.pos.load(), nodes))
                        })
                        .max()
                        .unwrap_or_default()
                });
            }
            self.level.should_unload.store(true, Relaxed);
            chunker::schedule_chunk_cleanup(self, self.entity_chunks_to_clean());
            // If autosave is configured and this tick will trigger an autosave, don't double notify
            if self.level.autosave_ticks == 0 {
                self.level.level_channel.notify();
            } else {
                let autosave = self.level.autosave_ticks as i64;
                if autosave == 0 || world_age % autosave != 0 {
                    self.level.level_channel.notify();
                }
            }
        }
        if self.level.autosave_ticks > 0 && self.level.save_enabled.load(Relaxed) {
            let autosave = self.level.autosave_ticks as i64;
            if autosave > 0 && world_age % autosave == 0 {
                self.level.should_save.store(true, Relaxed);
                self.level.level_channel.notify();
                if self.dragon_fight.is_some() {
                    let world = self.clone();
                    self.level.spawn_detached(async move {
                        let Ok(_permit) = world.transfers.try_acquire() else {
                            return;
                        };
                        if let Err(error) = world.save_dimension_data(false).await {
                            error!("Failed to autosave dimension: {error}");
                        }
                    });
                }
            }
        }
        self.update_weather(|weather| ((), weather.tick_weather(self).into_iter().flatten()))
            .is_ok()
    }

    fn skip_night_if_ready(self: &Arc<Self>) {
        let should_reset_weather = {
            let weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.can_have_weather()
                && weather.should_advance_cycle(self)
                && (weather.raining || weather.thundering)
        };

        if self.should_skip_night() {
            // Commands can change the clock while the tick waits for sleeping players.
            if let Err(err) = self.update_clock(|clock| {
                let time = clock.time_of_day + 24000;
                clock.set_time(time - time % 24000);
            }) {
                warn!(
                    "Failed to skip night in world {}: {err}",
                    self.get_world_name()
                );
                return;
            }

            self.wake_up_all_players();

            if should_reset_weather {
                let _ = self.update_weather(|weather| ((), weather.reset_weather_cycle()));
            }
        }
    }

    pub async fn tick_chunks(self: &Arc<Self>) -> Result<(), region::RegionAccessError> {
        self.tick_ready_chunks(&pumpkin_world::region::DeferredRegions::default())
            .await
    }

    async fn tick_ready_chunks(
        self: &Arc<Self>,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Result<(), region::RegionAccessError> {
        let deferred = deferred.clone();
        let (active_chunks, tick_data, random_tick_speed) = self
            .run_simulation(move |world| {
                let random_tick_speed = world.level_info.load().game_rules.random_tick_speed;
                let active_chunks = world.ticking_chunks(&deferred);
                let tick_data = world.level.collect_chunk_ticks(
                    &active_chunks.area,
                    random_tick_speed,
                    &deferred,
                );
                (active_chunks, tick_data, random_tick_speed)
            })
            .await?;

        self.apply_chunk_ticks(tick_data, &active_chunks).await?;

        self.tick_weather_and_spawning(active_chunks, random_tick_speed)
            .await
    }

    // ASYNC: Sample the active chunks on the simulation pool.
    async fn tick_weather_and_spawning(
        self: &Arc<Self>,
        active_chunks: TickingChunks,
        random_tick_speed: i64,
    ) -> Result<(), region::RegionAccessError> {
        let pending = self
            .run_simulation(move |world| {
                world.try_weather_and_spawning(active_chunks, random_tick_speed)
            })
            .await??;
        self.finish_weather_and_spawning(pending).await
    }

    // ASYNC: Weather and spawning must wait for the regions that cover these chunks.
    async fn tick_late_chunks(
        self: &Arc<Self>,
        active_chunks: TickingChunks,
        random_tick_speed: i64,
        spawn_passives: bool,
        pending_lightning: &mut Vec<ChunkPos>,
    ) -> Result<(), region::RegionAccessError> {
        if active_chunks.area.is_empty() {
            return Ok(());
        }
        let (pending, strikes) = self
            .run_simulation(move |world| {
                let mut strikes = Vec::new();
                let ticks = world.plan_chunk_weather_and_spawning(
                    active_chunks,
                    random_tick_speed,
                    false,
                    spawn_passives,
                    Some(&mut strikes),
                );
                (world.try_apply_weather_and_spawning(ticks), strikes)
            })
            .await?;
        pending_lightning.extend(strikes);
        self.finish_weather_and_spawning(pending?).await
    }

    /// When no chunk callbacks are due, the worker that collected them
    /// can start weather and spawning without another trip through the pool.
    fn try_weather_and_spawning(
        self: &Arc<Self>,
        active_chunks: TickingChunks,
        random_tick_speed: i64,
    ) -> Result<Option<PendingWeather>, pumpkin_scheduler::SchedulerError> {
        let ticks = self.plan_weather_and_spawning(active_chunks, random_tick_speed, true);
        self.try_apply_weather_and_spawning(ticks)
    }

    fn try_apply_weather_and_spawning(
        self: &Arc<Self>,
        ticks: WeatherAndSpawning,
    ) -> Result<Option<PendingWeather>, pumpkin_scheduler::SchedulerError> {
        use pumpkin_scheduler::SchedulerError;

        let Some(routes) = ticks.routes(self) else {
            return Ok(Some(PendingWeather::Shared(ticks)));
        };
        if routes.is_empty() {
            self.apply_weather_and_spawning(ticks);
            return Ok(None);
        }
        // In dry weather the only precipitation check is whether water can
        // freeze. With no spawn attempts, finish those checks on this worker
        // if every sampled region is free. A busy region can wait separately.
        let try_here = routes.len() == 1
            || matches!(&ticks.precipitation, Precipitation::Samples(samples) if samples.is_empty())
            || (ticks.spawning_chunks.is_empty() && !self.is_raining());
        let mut pending = Some(ticks);
        if try_here {
            match self.try_weather_in_regions(&routes, &mut pending) {
                Ok(()) => {}
                Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
                    if !self.regions().is_closed()
                        && routes
                            .iter()
                            .any(|&route| !self.regions().is_current(route)) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(ticks) = pending else {
            return Ok(None);
        };
        if routes.len() > 1
            && let Some(samples) = ticks.precipitation_groups(self)
        {
            return Ok(Some(PendingWeather::Precipitation(ticks, samples)));
        }
        Ok(Some(PendingWeather::Regions(ticks, routes)))
    }

    // Leave the original samples in place if any region is busy or has
    // retired. Rolling again could select positions in a different region.
    fn try_weather_in_regions(
        self: &Arc<Self>,
        routes: &[pumpkin_scheduler::RegionRoute],
        pending: &mut Option<WeatherAndSpawning>,
    ) -> Result<(), pumpkin_scheduler::SchedulerError> {
        use pumpkin_scheduler::{RegionOwner, SchedulerError};

        let mut apply = || {
            if !pending
                .as_ref()
                .and_then(|ticks| ticks.routes(self))
                .is_some_and(|current| current == routes)
            {
                return Ok(());
            }
            let ticks = pending
                .take()
                .ok_or(SchedulerError::InactiveRegionContext)?;
            self.apply_weather_and_spawning(ticks);
            Ok(())
        };
        let attempt = if let [route] = routes {
            self.regions().owner(*route)?.try_run(|_| apply())?
        } else {
            let owners = routes
                .iter()
                .map(|&route| self.regions().owner(route))
                .collect::<Result<Vec<_>, _>>()?;
            RegionOwner::try_run_group(owners, |_| apply())?
        };
        attempt.unwrap_or(Ok(()))
    }

    // ASYNC: Wait off the worker for the regions that can receive weather or spawn updates.
    async fn finish_weather_and_spawning(
        self: &Arc<Self>,
        pending: Option<PendingWeather>,
    ) -> Result<(), region::RegionAccessError> {
        let (ticks, routes) = match pending {
            None => return Ok(()),
            Some(PendingWeather::Shared(ticks)) => (ticks, None),
            Some(PendingWeather::Regions(ticks, routes)) => (ticks, Some(routes)),
            Some(PendingWeather::Precipitation(mut ticks, samples)) => {
                // If a region retired while waiting, only its untouched samples
                // belong in the ordered pass before spawning.
                let pending = self
                    .run_region_groups(samples, |world, context, positions| {
                        if !world
                            .regions()
                            .routes_for_chunks(positions.iter().map(BlockPos::chunk_position))
                            .is_some_and(|routes| {
                                routes
                                    .into_iter()
                                    .all(|route| context.contains_route(route))
                            })
                        {
                            return Ok(positions);
                        }
                        world.apply_precipitation(positions);
                        Ok(Vec::new())
                    })
                    .await?;
                ticks.precipitation = Precipitation::Samples(pending);
                let routes = ticks.routes(self);
                (ticks, routes)
            }
        };
        let mut remaining = ticks;
        let mut planned = routes;
        loop {
            let routes = if let Some(routes) = planned.take() {
                routes
            } else {
                // A newly loaded chunk may not have a region yet. Publish its
                // owner without expanding the weather pass to unrelated regions.
                let loaded = |pos: &ChunkPos| self.level.is_chunk_loaded(pos);
                remaining.spawning_chunks.retain(loaded);
                let mut origins = remaining.spawning_chunks.clone();
                match &mut remaining.precipitation {
                    Precipitation::Shared => {
                        return self
                            .run_shared_gameplay(move |world| {
                                world.apply_weather_and_spawning(remaining);
                            })
                            .await;
                    }
                    Precipitation::Samples(samples) => {
                        samples.retain(|pos| loaded(&pos.chunk_position()));
                        origins.extend(samples.iter().map(BlockPos::chunk_position));
                    }
                    Precipitation::Chunks(chunks) => {
                        chunks.retain(loaded);
                        origins.extend_from_slice(chunks);
                    }
                }
                self.level.maintain_regions_for(origins).await?;
                let Some(routes) = remaining.routes(self) else {
                    continue;
                };
                routes
            };
            if routes.is_empty() {
                return self
                    .run_simulation(move |world| world.apply_weather_and_spawning(remaining))
                    .await
                    .map_err(Into::into);
            }
            // A split or merge can retire the group while it waits. Only
            // unstarted work comes back, so the spawners still run once.
            let mut pending = self
                .run_region_groups(vec![(routes, remaining)], |world, context, jobs| {
                    if !jobs.iter().all(|ticks| {
                        ticks.routes(world).is_some_and(|routes| {
                            routes
                                .into_iter()
                                .all(|route| context.contains_route(route))
                        })
                    }) {
                        return Ok(jobs);
                    }
                    for ticks in jobs {
                        world.apply_weather_and_spawning(ticks);
                    }
                    Ok(Vec::new())
                })
                .await?;
            let Some(unstarted) = pending.pop() else {
                return Ok(());
            };
            remaining = unstarted;
        }
    }

    fn plan_weather_and_spawning(
        self: &Arc<Self>,
        active_chunks: TickingChunks,
        random_tick_speed: i64,
        tick_special_spawners: bool,
    ) -> WeatherAndSpawning {
        self.plan_chunk_weather_and_spawning(
            active_chunks,
            random_tick_speed,
            tick_special_spawners,
            spawn_persistent(self),
            None,
        )
    }

    fn prepare_special_spawners(&self, deferred: bool) -> Option<SpecialSpawners> {
        let info = self.level_info.load();
        let rules = &info.game_rules;
        if !rules.spawn_mobs || self.dimension != Dimension::OVERWORLD {
            return None;
        }
        let spawn_enemies = info.difficulty != Difficulty::Peaceful && rules.spawn_monsters;
        Some(SpecialSpawners {
            spawn_enemies,
            siege: if deferred {
                Some(village_siege::VillageSiege::deferred_tick(
                    self,
                    spawn_enemies,
                ))
            } else {
                self.village_siege.prepare_tick(self, spawn_enemies)
            },
        })
    }

    fn plan_chunk_weather_and_spawning(
        self: &Arc<Self>,
        active_chunks: TickingChunks,
        random_tick_speed: i64,
        tick_special_spawners: bool,
        spawn_passives: bool,
        pending_lightning: Option<&mut Vec<ChunkPos>>,
    ) -> WeatherAndSpawning {
        let regional = self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler);
        let spawn_state = self.spawn_state.load_full();
        let info = self.level_info.load();
        let rules = &info.game_rules;
        let spawn_enemies =
            info.difficulty != Difficulty::Peaceful && rules.spawn_monsters && rules.spawn_mobs;
        let spawn_list = spawn_list_for_tick(
            spawn_passives,
            &spawn_state,
            rules.spawn_mobs,
            spawn_enemies,
        );
        let special_spawns = tick_special_spawners
            .then(|| self.prepare_special_spawners(false))
            .flatten();
        // A strike can reach a rod in a busy region. Roll once for each ready
        // chunk and defer only the strikes until all regions have caught up.
        let thunder = self.is_raining() && self.is_thundering();
        let shared = !regional
            || (thunder && pending_lightning.is_none())
            || special_spawns.as_ref().is_some_and(|spawners| {
                spawners.siege.is_some()
                    || self.cat_spawner.is_due()
                    // Precipitation callbacks can enable any of these spawners.
                    || (spawners.spawn_enemies && (self.patrol_spawner.is_due() || self.phantom_spawner.is_due()))
                    || self.wandering_trader_spawner.is_due()
            });
        if !shared
            && thunder
            && let Some(strikes) = pending_lightning
        {
            let mut random = rng();
            for &chunk in active_chunks.loaded(&self.level).iter() {
                if random.random_range(0..100_000) == 0 {
                    strikes.push(chunk);
                }
            }
        }
        let precipitation = if shared {
            Precipitation::Shared
        } else if random_tick_speed > PRECIPITATION_CHANCE {
            Precipitation::Chunks(active_chunks.loaded(&self.level).to_vec())
        } else {
            let mut samples = Vec::new();
            if random_tick_speed > 0 {
                let mut random = rng();
                for &chunk in active_chunks.loaded(&self.level).iter() {
                    Self::sample_precipitation(&mut random, chunk, random_tick_speed, |pos| {
                        samples.push(pos);
                    });
                }
            }
            Precipitation::Samples(samples)
        };
        // Keep the same spawn origins while waiting for regions. A chunk
        // loaded in the meantime may belong to a region we didn't request.
        let spawning_chunks = if !shared && !spawn_list.is_empty() {
            active_chunks
                .loaded(&self.level)
                .iter()
                .copied()
                .filter(|&pos| spawn_state.has_nearby_player(pos))
                .collect()
        } else {
            Vec::new()
        };
        WeatherAndSpawning {
            active_chunks,
            random_tick_speed,
            precipitation,
            spawning_chunks,
            spawn_state,
            spawn_list,
            special_spawns,
        }
    }

    fn apply_precipitation(self: &Arc<Self>, samples: Vec<BlockPos>) {
        let _scope = tick::ChunkTickScope::enter(self, FxHashSet::default());
        for pos in samples {
            if self.level.is_chunk_loaded(&pos.chunk_position()) {
                self.tick_precipitation(pos);
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    fn apply_weather_and_spawning(self: &Arc<Self>, ticks: WeatherAndSpawning) {
        let _scope = tick::ChunkTickScope::enter(self, FxHashSet::default());

        let WeatherAndSpawning {
            active_chunks,
            random_tick_speed,
            precipitation,
            spawning_chunks: origins,
            spawn_state,
            spawn_list,
            special_spawns,
        } = ticks;
        let shared = matches!(precipitation, Precipitation::Shared);
        let server_ref = self.server.upgrade();
        let mut phase_guard = server_ref
            .as_ref()
            .map(|server| server.plugin_manager.read_handler_registry());
        let has_weather_callbacks = server_ref
            .as_ref()
            .is_some_and(|server| tick::plugins_observe_world_tick(&server.plugin_manager));
        if has_weather_callbacks {
            // Drop the registration barrier so weather/spawning event handlers can register
            // new handlers without deadlocking.
            phase_guard = None;
        }
        let read_weather = || {
            let weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (weather.raining, weather.thundering)
        };
        let (is_raining, mut is_thundering) = read_weather();
        let loaded = active_chunks.loaded(&self.level);
        match precipitation {
            Precipitation::Samples(samples) => self.apply_precipitation(samples),
            Precipitation::Chunks(chunks) => {
                let mut random = rng();
                for chunk in chunks {
                    if self.level.is_chunk_loaded(&chunk) {
                        Self::sample_precipitation(&mut random, chunk, random_tick_speed, |pos| {
                            self.tick_precipitation(pos);
                        });
                    }
                }
            }
            Precipitation::Shared => {
                let mut random = rng();
                for &chunk in loaded.iter() {
                    let (chunk_raining, chunk_thundering) = if has_weather_callbacks {
                        read_weather()
                    } else {
                        (is_raining, is_thundering)
                    };
                    self.tick_chunk_weather(
                        chunk,
                        random_tick_speed,
                        chunk_raining,
                        chunk_thundering,
                        &mut random,
                    );
                }
            }
        }
        if has_weather_callbacks {
            is_thundering = read_weather().1;
        }

        // Inhabited time follows simulation distance, even outside the spawn radius.
        if loaded.len() >= 128 {
            loaded.par_chunks(64).for_each(|batch| {
                for pos in batch {
                    self.level.read_chunk_sync(pos, |chunk| {
                        chunk.inhabited_time.fetch_add(1, Relaxed);
                    });
                }
            });
        } else {
            for pos in loaded.iter() {
                self.level.read_chunk_sync(pos, |chunk| {
                    chunk.inhabited_time.fetch_add(1, Relaxed);
                });
            }
        }
        if !spawn_list.is_empty() {
            // Keep collected chunks published until natural spawning finishes reading them.
            let _spawn_unloads = self.level.hold_unloads();
            let mut spawning_chunks = std::mem::take(
                &mut *self
                    .spawning_chunks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            let border = self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let positions = if shared { loaded.as_ref() } else { &origins };
            for pos in positions {
                if !border.contains_chunk(pos.x, pos.y)
                    || (shared && !spawn_state.has_nearby_player(*pos))
                {
                    continue;
                }
                if let Some(chunk) = self.level.read_chunk_sync(pos, std::clone::Clone::clone) {
                    spawning_chunks.push((*pos, chunk));
                }
            }
            // Each spawn changes the mob caps for later attempts, including those in other regions.
            spawning_chunks.shuffle(&mut rng());
            let refresh_on_spawn = self.server.upgrade().is_some_and(|server| {
                server
                    .plugin_manager
                    .has_handlers::<crate::plugin::entity::entity_mount::EntityMountEvent>()
            });
            let mut spawn_ctx = spawner::natural_spawner::SpawnPassContext::for_world(self, border);
            spawn_ctx.refresh_on_spawn = refresh_on_spawn;
            for (pos, chunk) in &spawning_chunks {
                if refresh_on_spawn {
                    spawn_ctx.refresh(self);
                }
                spawner::natural_spawner::spawn_for_chunk_with_context(
                    self,
                    *pos,
                    chunk,
                    &spawn_state,
                    &spawn_list,
                    is_thundering,
                    &mut spawn_ctx,
                );
            }
            spawning_chunks.clear();
            *self
                .spawning_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = spawning_chunks;
        }
        drop(phase_guard);

        if let Some(spawners) = special_spawns {
            self.tick_special_spawners(spawners);
        }
    }

    fn tick_special_spawners(self: &Arc<Self>, spawners: SpecialSpawners) {
        self.phantom_spawner.tick(self, spawners.spawn_enemies);
        self.patrol_spawner.tick(self, spawners.spawn_enemies);
        self.cat_spawner.tick(self);
        if let Some(tick) = spawners.siege {
            self.village_siege
                .run_tick(self, spawners.spawn_enemies, tick);
        }
        self.wandering_trader_spawner.tick(self);
    }

    pub fn tick_spawning_chunk(
        self: &Arc<Self>,
        chunk_pos: Vector2<i32>,
        chunk: &Arc<ChunkData>,
        spawn_list: &Vec<&'static MobCategory>,
        spawn_state: &Arc<SpawnState>,
    ) {
        if spawn_list.is_empty()
            || !self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_chunk(chunk_pos.x, chunk_pos.y)
        {
            return;
        }
        spawn_for_chunk(
            self,
            chunk_pos,
            chunk,
            spawn_state,
            spawn_list,
            self.is_thundering(),
        );
    }

    fn sample_precipitation(
        rand_gen: &mut impl rand::Rng,
        chunk_pos: ChunkPos,
        random_tick_speed: i64,
        mut sample: impl FnMut(BlockPos),
    ) {
        let samples = random_tick_speed.max(0);
        let min_x = chunk_pos.x << 4;
        let min_z = chunk_pos.y << 4;
        for _ in 0..samples {
            if rand_gen.random_range(0..PRECIPITATION_CHANCE) == 0 {
                let rand_val = rand_gen.random::<i32>() >> 2;
                let random_pos =
                    BlockPos::new(min_x + (rand_val & 15), 0, min_z + ((rand_val >> 8) & 15));
                sample(random_pos);
            }
        }
    }

    // NOTE: This function doesn't actually await on anything, it just spawns two tokio tasks
    /// IMPORTANT: Chunks have to be non-empty
    fn spawn_world_entity_chunks(self: &Arc<Self>, player: Arc<Player>, chunks: Vec<Vector2<i32>>) {
        #[cfg(debug_assertions)]
        let inst = std::time::Instant::now();

        // Note: `chunks` originates from `Cylindrical::changed_chunks`, which is
        // already ordered from closest to farthest from center by the precompiled
        // cylindrical chunk view LUT. No re-sorting needed.

        let mut entity_receiver = self.level.receive_entity_chunks(chunks);
        let level = self.level.clone();
        let world = self.clone();

        player.clone().spawn_task(async move {
            'main: loop {
                let recv_result = tokio::select! {
                    () = player.client.await_close_interrupt() => {
                        debug!("Canceling player packet processing");
                        None
                    },
                    recv_result = entity_receiver.recv() => {
                        recv_result
                    }
                };

                let Some((chunk_weak, _first_load)) = recv_result else {
                    break;
                };

                let Some(chunk) = chunk_weak.upgrade() else {
                    continue;
                };

                let position = Vector2::new(chunk.x, chunk.z);

                if !level.is_chunk_watched(&position) {
                    // No longer watched: don't make its entities live. Leave the
                    // serialized data untouched so the normal unload path persists
                    // it as-is (nothing went live, so there is nothing to save).
                    trace!(
                        "Received entity chunk {:?}, but it is no longer watched; leaving it for the unload path",
                        &position
                    );
                    continue 'main;
                }

                // Hold the entry while checking publication so a load between
                // this check and registration cannot miss the waiting player.
                if !level.is_chunk_loaded(&position) {
                    let mut waiting = world.waiting_for_terrain.entry(position).or_default();
                    if !level.is_chunk_loaded(&position) && level.is_chunk_watched(&position) {
                        waiting.insert(player.gameprofile.id, Arc::downgrade(&player));
                        continue;
                    }
                }
                world.activate_watched_chunk(&player, &chunk, position).await;
            }

            #[cfg(debug_assertions)]
            debug!("Chunks queued after {}ms", inst.elapsed().as_millis());
        });
    }

    // ASYNC: A save can hold the activation lock across disk writes. Wait for
    // it outside the player's region, then recheck the watch and chunk identity.
    async fn activate_watched_chunk(
        self: &Arc<Self>,
        player: &Arc<Player>,
        chunk: &SyncEntityChunk,
        position: ChunkPos,
    ) {
        loop {
            let candidate = chunk.clone();
            let result = self
                .run_player_chunk_job(
                    player.clone(),
                    region::PlayerChunks::Watched(position),
                    move |world, player| {
                        if !world.level.is_chunk_watched(&position)
                            || !player
                                .watched_section
                                .load()
                                .is_within_distance(position.x, position.y)
                        {
                            return false;
                        }
                        if let Some(entities) = world.activate_entity_chunk(&candidate) {
                            for entity in entities {
                                player.try_restore_vehicle(&entity);
                            }
                        } else if candidate.live.load(Ordering::Acquire) {
                            world
                                .entity_tracker
                                .update_player_chunks(&player, &world, &[position]);
                        } else {
                            return world.level.read_entity_chunk_sync(&position, |current| {
                                Arc::ptr_eq(current, &candidate)
                            }) == Some(true);
                        }
                        false
                    },
                )
                .await;
            match result {
                Ok(Some(true)) => tokio::select! {
                    () = player.client.await_close_interrupt() => return,
                    () = self.level.cancel_token.cancelled() => return,
                    _guard = chunk.activation_lock.lock() => {}
                },
                Err(error) if !error.is_owner_unavailable() => {
                    warn!("Failed to activate watched entity chunk {position:?}: {error}");
                    return;
                }
                _ => return,
            }
        }
    }

    /// Keeps loaded entity chunks in range of non-stopped raids from being evicted while
    /// simulation distance holds their block chunks open outside player view distance.
    pub(crate) fn retain_active_raid_entity_chunks(&self, chunks_to_clean: &mut Vec<Vector2<i32>>) {
        if chunks_to_clean.is_empty() {
            return;
        }
        let centers: Vec<Vector2<i32>> = {
            let _raids_tick = self
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let raids = self
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            raids
                .raid_map
                .values()
                .filter(|raid| !raid.is_stopped())
                .map(|raid| raid.center.chunk_position())
                .collect()
        };
        if centers.is_empty() {
            return;
        }
        chunks_to_clean.retain(|pos| {
            let retained = self.level.is_chunk_loaded(pos)
                && centers.iter().any(|center| {
                    (pos.x - center.x).abs() <= raid::RAID_CHUNK_RADIUS
                        && (pos.y - center.y).abs() <= raid::RAID_CHUNK_RADIUS
                });
            if retained {
                // Flush block-entity state into the loaded chunk before tickets can release it.
                self.save_block_entities(*pos);
            }
            !retained
        });
    }

    /// Raids and scheduled ticks can need entities beyond player view distance.
    /// Load asynchronously to avoid re-entering `raids_tick_lock`.
    pub(crate) fn request_entity_chunk(self: &Arc<Self>, pos: Vector2<i32>) {
        if self
            .level
            .get_entity_chunk_sync(&pos)
            .is_some_and(|chunk| chunk.live.load(Ordering::Acquire))
        {
            return;
        }
        {
            let mut pending = self
                .pending_entity_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !pending.insert(pos) {
                return;
            }
        }
        let world = self.clone();
        if !self.level.spawn_detached(async move {
            match world.level.load_entity_chunk(pos).await {
                Ok(chunk) => {
                    let result = world
                        .run_chunk_job(pos, move |world| {
                            if world.level.is_chunk_loaded(&pos) {
                                world.activate_entity_chunk(&chunk);
                            }
                        })
                        .await;
                    if let Err(error) = result
                        && !error.is_owner_unavailable()
                    {
                        warn!("Failed to activate raid entity chunk {pos:?}: {error}");
                    }
                }
                Err(err) => error!("Failed to load entity chunk {pos:?}: {err}"),
            }
            world
                .pending_entity_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pos);
        }) {
            self.pending_entity_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pos);
        }
    }

    const PENDING_STRUCTURE_SPAWN: &str = "PumpkinPendingStructureSpawn";

    /// Makes saved entities in a loaded chunk live once.
    // TODO: vanilla adds loaded entities between ticks (`processPendingLoads`). Here a task
    // adds them at once, so code running mid-tick, like entity ticks or block ticks in a
    // neighboring chunk, can see them a tick early. Scheduled ticks wait for the next tick.
    pub(crate) fn activate_entity_chunk(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let position = Vector2::new(chunk.x, chunk.z);
        // An unsupported entity file leaves an uncached placeholder. Only the
        // loader may publish a chunk, or a later save could overwrite that file.
        let data = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let activation = chunk.activation_lock.try_lock().ok()?;
        if chunk.live.load(Ordering::Acquire)
            || !self
                .level
                .read_entity_chunk_sync(&position, |current| Arc::ptr_eq(current, chunk))?
        {
            return None;
        }
        let mut entity_nbts = data.clone();
        drop(data);
        self.generated_spawns
            .exclude_arrivals(position, &mut entity_nbts);
        let mut entities = Vec::new();
        let mut pairings = Some(Vec::new());
        for entity_nbt in &entity_nbts {
            let Some(root) = load_entity_from_nbt(entity_nbt, Vector3::default(), self) else {
                continue;
            };
            let members = self_and_passengers(&root);
            if let Some(id) = entity_nbt.get_uuid(Self::PENDING_STRUCTURE_SPAWN)
                && let Some(spawn) = members.iter().find(|e| e.get_entity().entity_uuid == id)
                && !self.allow_entity_spawn(spawn.as_ref())
            {
                continue;
            }
            for entity in members {
                match entity.get_mob() {
                    Some(mob) => mob.mob_init_data_tracker(),
                    None => entity.init_data_tracker(),
                }

                entity.clear_motion_on_chunk_load();
                let restored = entity
                    .get_mob()
                    .and_then(|mob| mob.as_raider())
                    .filter(|raider| raider.get_raider_data().raid_id.load().is_some());
                let raid_guard = restored.map(|_| {
                    self.raids_tick_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                });
                if !self.register_claimed_entity(&entity, || true, &mut pairings) {
                    continue;
                }
                if let Some(raider) = restored {
                    raider.register_restored_raid_membership();
                }
                drop(raid_guard);
                self.add_pending_riders(&entity, &mut pairings);
                entities.push(entity);
            }
        }
        entities.extend(
            self.register_generated_entities(chunk, &mut pairings)
                .unwrap_or_default(),
        );
        chunk.activation_revision.fetch_add(1, Ordering::Release);
        chunk.live.store(true, Ordering::Release);
        self.level
            .queue_entity_tick_update(Vector2::new(chunk.x, chunk.z));
        // Spawn callbacks can save this chunk and take the activation lock again.
        drop(activation);
        self.finish_pairings(pairings);
        Some(entities)
    }

    fn activate_generated_entities(
        self: &Arc<Self>,
        position: Vector2<i32>,
    ) -> Vec<Arc<dyn EntityBase>> {
        let Some(chunk) = self.level.get_entity_chunk_sync(&position) else {
            return Vec::new();
        };
        if self.level.is_chunk_loaded(&position)
            && let Some((_, waiting)) = self.waiting_for_terrain.remove(&position)
            && !waiting.is_empty()
        {
            let world = self.clone();
            let candidate = chunk.clone();
            self.level.spawn_task(async move {
                for player in waiting.into_values().filter_map(|weak| weak.upgrade()) {
                    if world.level.is_chunk_watched(&position)
                        && player
                            .watched_section
                            .load()
                            .is_within_distance(position.x, position.y)
                    {
                        world
                            .activate_watched_chunk(&player, &candidate, position)
                            .await;
                    }
                }
            });
        }
        let data = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(activation) = chunk.activation_lock.try_lock() else {
            self.pending_activation.push(position);
            return Vec::new();
        };
        drop(data);
        if !chunk.live.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut pairings = Some(Vec::new());
        let Some(entities) = self.register_generated_entities(&chunk, &mut pairings) else {
            return Vec::new();
        };
        chunk.activation_revision.fetch_add(1, Ordering::Release);
        drop(activation);
        self.finish_pairings(pairings);
        entities
    }

    fn register_generated_entities(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
        pairings: &mut PendingPairings,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let position = Vector2::new(chunk.x, chunk.z);
        let (batch, generated) = self
            .level
            .read_chunk_sync(&position, |terrain| {
                terrain.pending_generated_entities(chunk)
            })
            .flatten()?;
        let mut finalized = Vec::with_capacity(generated.len());
        let mut entities = Vec::new();
        for (kind, entity) in self.prepare_generated_entities(chunk, generated).flatten() {
            match kind {
                GenerationSpawn::Mob { .. } => {
                    entity.init_data_tracker();
                    if self.spawn_generated_entity(&entity, &mut finalized, || {
                        self.track_spawned_entity_with(&entity, None, pairings)
                    }) {
                        entities.push(entity);
                    }
                }
                GenerationSpawn::Structure { .. } => {
                    self.spawn_generated_entity(&entity, &mut finalized, || {
                        self.spawn_entity_with_pairings(entity.clone(), || true, pairings)
                    });
                }
            }
        }
        self.record_generated_entities(chunk, batch, &finalized);
        Some(entities)
    }

    fn prepare_generated_entities(
        self: &Arc<Self>,
        chunk: &SyncEntityChunk,
        mut generated: Vec<GeneratedEntity>,
    ) -> impl Iterator<Item = Option<(GenerationSpawn, Arc<dyn EntityBase>)>> {
        // Older entity files do not record a batch ID. Skip only the mobs
        // already present in that file, keeping the rest of each spawn group.
        {
            let saved = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !saved.is_empty() {
                let uuids: FxHashSet<_> = saved
                    .iter()
                    .filter_map(|record| record.get_uuid("UUID"))
                    .collect();
                generated.retain(|spawn| {
                    !matches!(spawn.spawn, GenerationSpawn::Mob { .. })
                        || spawn
                            .nbt
                            .get_uuid("UUID")
                            .is_none_or(|uuid| !uuids.contains(&uuid))
                });
            }
        }
        let mut groups = FxHashMap::default();
        generated.into_iter().map(move |spawn| {
            let entity = match spawn.spawn {
                GenerationSpawn::Mob { group } => {
                    let entity = load_entity_from_nbt(&spawn.nbt, Vector3::default(), self)?;
                    let group_data = crate::entity::mob::spawn::finalize_spawn(
                        &entity,
                        self,
                        crate::entity::mob::spawn::EntitySpawnReason::ChunkGeneration(spawn.biome),
                        groups.remove(&group),
                    );
                    if let Some(group_data) = group_data {
                        groups.insert(group, group_data);
                    }
                    entity
                }
                GenerationSpawn::Structure { finalize } => {
                    self.prepare_structure_entity(spawn.nbt, Some(spawn.biome), finalize)?
                }
            };
            Some((spawn.spawn, entity))
        })
    }

    fn spawn_generated_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        finalized: &mut Vec<Arc<dyn EntityBase>>,
        spawn: impl FnOnce() -> bool,
    ) -> bool {
        // A jockey can choose an existing chicken. Only a new mount belongs to this batch.
        let mount = entity
            .get_mob()
            .and_then(|mob| mob.get_mob_entity().pending_vehicle())
            .filter(|vehicle| {
                self.get_entity_by_id(vehicle.get_entity().entity_id)
                    .is_none()
            });
        if !spawn() {
            return false;
        }
        if let Some(mount) = mount {
            finalized.push(mount);
        }
        finalized.push(entity.clone());
        true
    }

    fn record_generated_entities(
        &self,
        chunk: &SyncEntityChunk,
        batch: u64,
        finalized: &[Arc<dyn EntityBase>],
    ) {
        let pos = Vector2::new(chunk.x, chunk.z);
        self.generated_spawns.track(pos, finalized);
        let records: Vec<_> = finalized
            .iter()
            .filter(|entity| {
                saving_vehicle(entity.as_ref())
                    .is_none_or(|vehicle| !finalized.iter().any(|root| Arc::ptr_eq(root, &vehicle)))
            })
            .map(|entity| {
                if entity.get_entity().has_passengers() {
                    self.generated_spawns
                        .track(pos, &self_and_passengers(entity));
                }
                let mut record = NbtCompound::new();
                entity.write_nbt(&mut record);
                record
            })
            .collect();
        chunk.finish_generation(batch, records);
    }

    pub(crate) fn detach_region_member(&self, member: RegionMember) {
        let _registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.regions().remove_member(member);
    }

    #[expect(clippy::needless_pass_by_value)]
    pub fn spawn_entity_non_save(&self, entity: Arc<dyn EntityBase>) {
        self.track_spawned_entity(&entity, None);
    }

    fn track_spawned_entity(&self, entity: &Arc<dyn EntityBase>, spawning: Option<&SpawnState>) {
        self.track_spawned_entity_with(entity, spawning, &mut None);
    }

    fn track_spawned_entity_with(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
        pairings: &mut PendingPairings,
    ) -> bool {
        if !self.register_for_pairing(entity, spawning, |tracked| {
            self.pair_or_defer(tracked, pairings);
        }) {
            return false;
        }
        self.add_pending_riders(entity, pairings);
        true
    }

    fn finish_pairings(&self, pending: PendingPairings) {
        for tracked in pending.into_iter().flatten() {
            self.entity_tracker.pair_registered(&tracked, self);
        }
    }

    fn pair_or_defer(
        &self,
        tracked: Option<Arc<entity_tracker::TrackedEntity>>,
        pairings: &mut PendingPairings,
    ) {
        if let Some(tracked) = tracked {
            if let Some(pending) = pairings {
                pending.push(tracked);
            } else {
                self.entity_tracker.pair_registered(&tracked, self);
            }
        }
    }

    // Finish registration before a spawn callback can remove or transfer the entity.
    fn register_for_pairing(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
        pair: impl FnOnce(Option<Arc<entity_tracker::TrackedEntity>>),
    ) -> bool {
        if entity.get_entity().is_removed() {
            return false;
        }
        let tracked = self.entity_tracker.register_entity(entity);
        self.register_entity(entity, spawning);
        self.record_tick_spawn(entity.get_entity().entity_id);
        pair(tracked);
        true
    }

    fn register_entity(&self, entity: &Arc<dyn EntityBase>, spawning: Option<&SpawnState>) {
        let base_entity = entity.get_entity();
        let state = self.spawn_state.load_full();
        state.add_entity(self, entity.as_ref());

        let registered = {
            let _registration = self
                .entity_registration
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A recount may have replaced the state. Count the entity before
            // publishing it so removal always has a matching entry to debit.
            let registered = self.spawn_state.load_full();
            if !Arc::ptr_eq(&state, &registered) {
                registered.add_entity(self, entity.as_ref());
            }
            // Queue membership before a tick can see the entity in its snapshot.
            self.regions()
                .add_member(base_entity.region_member(), || base_entity.chunk_pos.load());
            self.entities.push(entity, &self.entity_index);
            registered
        };
        // A delayed spawning pass still checks its original local caps and
        // spawn costs even if the next tick has already counted the world.
        if let Some(spawning) = spawning
            && !std::ptr::eq(spawning, state.as_ref())
            && !std::ptr::eq(spawning, registered.as_ref())
        {
            spawning.add_entity(self, entity.as_ref());
        }
    }

    /// Records the sequential order of an entity spawned while an entity ticks.
    fn record_tick_spawn(&self, entity_id: i32) {
        if let Some(order) = order::next_entity_order() {
            let mut spawns = self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            spawns.push((order, entity_id));
            self.has_tick_spawns.store(true, Ordering::Release);
        }
    }

    /// Restore list order before this turn's entities can tick again.
    /// Other turns can still be spawning, so keep their records and list slots.
    fn order_tick_spawns(&self, belongs_to_turn: impl Fn(u64) -> bool) {
        if !self.has_tick_spawns.load(Ordering::Acquire) {
            return;
        }
        let orders: FxHashMap<i32, u64> = {
            let mut spawns = self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let orders = spawns
                .extract_if(.., |(order, _)| belongs_to_turn(*order))
                .map(|(order, entity_id)| (entity_id, order))
                .collect();
            self.has_tick_spawns
                .store(!spawns.is_empty(), Ordering::Release);
            orders
        };
        if orders.len() < 2 {
            return;
        }
        self.entities.order_spawns(&orders);
    }

    /// Adds the riders a mob queued while being finalized (vanilla `addFreshEntityWithPassengers`).
    fn add_pending_riders(&self, vehicle: &Arc<dyn EntityBase>, pairings: &mut PendingPairings) {
        if vehicle.get_entity().is_removed() {
            return;
        }
        let Some(mob) = vehicle.get_mob() else {
            return;
        };
        if let Some(own_vehicle) = mob.get_mob_entity().take_pending_vehicle() {
            // Taken first so this mob mounts before the vehicle's other riders.
            let riders = own_vehicle
                .get_mob()
                .map(|vehicle| vehicle.get_mob_entity().take_pending_riders())
                .unwrap_or_default();
            // A jockey can mount a mob that is already in the world.
            if self
                .get_entity_by_id(own_vehicle.get_entity().entity_id)
                .is_none()
            {
                own_vehicle.init_data_tracker();
                self.add_entity_with(own_vehicle.clone(), || true, pairings);
            }
            own_vehicle
                .get_entity()
                .add_passenger(own_vehicle.clone(), vehicle.clone());
            for rider in riders {
                rider.init_data_tracker();
                self.add_entity_with(rider.clone(), || true, pairings);
                own_vehicle
                    .get_entity()
                    .add_passenger(own_vehicle.clone(), rider);
            }
        }
        for rider in mob.get_mob_entity().take_pending_riders() {
            rider.init_data_tracker();
            self.add_entity_with(rider.clone(), || true, pairings);
            vehicle.get_entity().add_passenger(vehicle.clone(), rider);
        }
    }

    /// Returns `false` when a plugin cancels the [`EntitySpawnEvent`].
    ///
    /// [`EntitySpawnEvent`]: crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent
    pub fn spawn_entity(self: &Arc<Self>, entity: Arc<dyn EntityBase>) -> bool {
        self.spawn_entity_with(entity, || true)
    }

    /// Runs the final placement check after plugin approval and before tracking the entity.
    pub(crate) fn spawn_entity_with(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
    ) -> bool {
        self.spawn_entity_with_pairings(entity, before_spawn, &mut None)
    }

    fn spawn_entity_with_pairings(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
        pairings: &mut PendingPairings,
    ) -> bool {
        if !self.allow_entity_spawn(entity.as_ref()) {
            return false;
        }

        entity.init_data_tracker();
        self.add_entity_with(entity, before_spawn, pairings)
    }

    fn allow_entity_spawn(self: &Arc<Self>, entity: &dyn EntityBase) -> bool {
        let mut event = crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent::new(
            entity.get_entity().entity_id,
            entity.get_entity().entity_type.id.to_string(),
            entity.get_entity().pos.load(),
            self.clone(),
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        !event.cancelled
    }

    /// Fires [`CreatureSpawnEvent`], then spawns the entity; `false` if either event is cancelled.
    ///
    /// [`CreatureSpawnEvent`]: crate::plugin::api::events::entity::creature_spawn::CreatureSpawnEvent
    pub fn spawn_creature(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        reason: crate::plugin::api::events::entity::creature_spawn::CreatureSpawnReason,
        player: Option<Arc<Player>>,
    ) -> bool {
        let base = entity.get_entity();
        let mut event = crate::plugin::api::events::entity::creature_spawn::CreatureSpawnEvent::new(
            base.entity_id,
            base.entity_type.resource_name.to_string(),
            base.pos.load(),
            self.clone(),
            reason,
            player,
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return false;
        }
        self.spawn_entity(entity)
    }

    pub fn add_entity_silent(&self, entity: Arc<dyn EntityBase>) -> bool {
        self.add_entity_with(entity, || true, &mut None)
    }

    #[expect(clippy::needless_pass_by_value)]
    fn add_entity_with(
        &self,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
        pairings: &mut PendingPairings,
    ) -> bool {
        if !self.register_claimed_entity(&entity, before_spawn, pairings) {
            return false;
        }
        self.add_pending_riders(&entity, pairings);
        true
    }

    fn register_claimed_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
        pairings: &mut PendingPairings,
    ) -> bool {
        let base_entity = entity.get_entity();
        if base_entity.removed.load(Ordering::Acquire) {
            return false;
        }

        // Keep the UUID reserved until the entity is visible in the index.
        let uuid = base_entity.entity_uuid;
        let Some(pending) = self.entity_index.try_claim_entity_uuid(uuid, || {
            self.entity_index.has_uuid(&self.entities, uuid)
                || self
                    .entity_index
                    .has_player_uuid(&self.players.load_full(), uuid)
        }) else {
            return false;
        };

        if !before_spawn() || base_entity.is_removed() {
            return false;
        }

        self.register_for_pairing(entity, None, |tracked| {
            drop(pending);
            self.pair_or_defer(tracked, pairings);
        })
    }

    pub fn remove_entity(&self, entity: &dyn EntityBase) {
        self.discard_entity(entity);
    }

    /// Returns whether this call claimed the entity's removal.
    pub(crate) fn discard_entity(&self, entity: &dyn EntityBase) -> bool {
        self.remove_entity_with_reason(entity, RemovalReason::Discarded)
    }

    pub(crate) fn remove_entity_with_reason(
        &self,
        entity: &dyn EntityBase,
        reason: RemovalReason,
    ) -> bool {
        // Entity::remove passes its base projection; retain the registered living owner.
        let entity_id = entity.get_entity().entity_id;
        let registered = self
            .entity_tracker
            .get_tracked_entity(entity_id)
            .map(|tracked| tracked.entity.clone())
            .or_else(|| self.get_entity_by_id(entity_id));
        let entity = registered.as_deref().unwrap_or(entity);
        let base_entity = entity.get_entity();
        if base_entity
            .removal_reason
            .compare_exchange(None, Some(reason))
            .is_err()
        {
            return false;
        }
        entity.on_remove(reason);
        base_entity.removed.store(true, Ordering::Release);

        if let Some(vehicle) = base_entity.get_vehicle() {
            vehicle
                .get_entity()
                .remove_passenger_on_disconnect(base_entity.entity_id);
            if reason.should_destroy() {
                self.game_event(
                    Some(entity),
                    pumpkin_data::game_event::GameEvent::EntityDismount,
                    vehicle.get_entity().pos.load(),
                );
            }
        }
        let passengers = base_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            base_entity.remove_passenger(passenger.get_entity().entity_id);
        }

        self.entity_tracker.remove_entity(entity, self);
        self.unregister_entity(entity);
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().finish_removal(mob);
        }
        if reason.should_destroy() && entity.get_player().is_none() {
            let name = entity.get_scoreboard_name();
            self.scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entity_removed(self, &name);
        }
        true
    }

    fn retain_ticking_entities(&self, pos: Vector2<i32>, active: &ActiveChunks) -> bool {
        active.contains(&pos)
            || (active.in_block_ticking_range(pos) && self.level.is_chunk_loaded(&pos))
    }

    pub(crate) fn entity_chunks_to_clean(&self) -> Vec<Vector2<i32>> {
        let active = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut chunks = self.level.clean_memory();
        chunks.retain(|pos| !self.retain_ticking_entities(*pos, &active));
        // Worldgen can spawn mobs before their entity chunk has ever been loaded.
        let mut missing = FxHashSet::default();
        for entity in self.entities.load().iter() {
            let pos = saved_chunk_pos(entity.as_ref());
            if !active.contains(&pos)
                && !self.level.is_chunk_loaded(&pos)
                && self.level.get_entity_chunk_sync(&pos).is_none()
                && !self.level.is_chunk_retained(&pos)
            {
                missing.insert(pos);
            }
        }
        chunks.extend(missing);
        chunks
    }

    pub(crate) fn unregister_entity(&self, entity: &dyn EntityBase) {
        let entity_id = entity.get_entity().entity_id;
        let registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.entities.remove_by_id(entity_id, &self.entity_index);
        self.regions()
            .remove_member(entity.get_entity().region_member());
        let state = self.spawn_state.load_full();
        drop(registration);
        state.remove_entity(self, entity);
    }

    async fn entity_chunks_for_unload(
        &self,
        chunks_set: &FxHashSet<ChunkPos>,
    ) -> FxHashMap<ChunkPos, SyncEntityChunk> {
        // A generated mob can be the first entity in a chunk. Finish any
        // required reads before removing it from the registry.
        let mut loaded = FxHashMap::default();
        for &pos in chunks_set {
            self.waiting_for_terrain
                .remove_if(&pos, |_, _| !self.level.is_chunk_watched(&pos));
            if let Some(chunk) = self.level.get_entity_chunk_sync(&pos) {
                loaded.insert(pos, chunk);
            }
        }
        if loaded.len() < chunks_set.len() {
            let missing: FxHashSet<_> = self
                .entities
                .load()
                .iter()
                .map(|entity| saved_chunk_pos(entity.as_ref()))
                .filter(|pos| chunks_set.contains(pos) && !loaded.contains_key(pos))
                .collect();
            for pos in missing {
                loaded.insert(pos, self.level.get_entity_chunk(pos).await);
            }
        }
        // Chunks without an entity file may still have block entities to unload.
        for pos in chunks_set.iter().filter(|pos| !loaded.contains_key(pos)) {
            if !self.level.is_chunk_retained(pos) {
                self.level
                    .read_chunk_sync(pos, |chunk| self.sync_block_entities_to_chunk(chunk, true));
            }
        }
        loaded
    }

    fn detach_entities_for_unload(&self, chunks: &FxHashSet<ChunkPos>) -> Option<UnloadedEntities> {
        let _registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entities_to_remove: Vec<_> = self
            .entities
            .load()
            .iter()
            .filter_map(|entity| {
                let pos = saved_chunk_pos(entity.as_ref());
                chunks.contains(&pos).then(|| (pos, entity.clone()))
            })
            .collect();
        if !self
            .generated_spawns
            .can_detach(chunks, &entities_to_remove)
        {
            return None;
        }
        self.entities.remove_ids(
            entities_to_remove
                .iter()
                .map(|(_, entity)| entity.get_entity().entity_id),
            &self.entity_index,
        );

        for (_, entity) in &entities_to_remove {
            self.regions()
                .remove_member(entity.get_entity().region_member());
        }
        Some((entities_to_remove, self.spawn_state.load_full()))
    }

    pub async fn remove_entities_in_chunks(
        self: &Arc<Self>,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) {
        // A snapshot must see the entities either in the registry or in the chunk records.
        let save_guard = self.dimension_data_save_lock.lock().await;
        let active = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut chunks_set: FxHashSet<_> = chunks
            .into_iter()
            .map(|c| *c.borrow())
            .filter(|pos| {
                !self.retain_ticking_entities(*pos, &active) && !self.level.is_chunk_retained(pos)
            })
            .collect();
        if chunks_set.is_empty() {
            return;
        }
        let loaded = self.entity_chunks_for_unload(&chunks_set).await;
        // Registration can add entities while an unload waits. Leave active
        // registrations for the next sweep and take a fresh snapshot below.
        let mut guards = Vec::with_capacity(loaded.len());
        let mut unloading = FxHashMap::default();
        for (&pos, chunk) in &loaded {
            if let Ok(guard) = chunk.activation_lock.clone().try_lock_owned()
                && self
                    .level
                    .read_entity_chunk_sync(&pos, |current| Arc::ptr_eq(current, chunk))
                    == Some(true)
            {
                guards.push(guard);
                unloading.insert(pos, chunk.clone());
            }
        }
        if unloading.is_empty() {
            return;
        }
        let guards: Arc<[_]> = guards.into();
        if let Err(err) = self
            .generated_spawns
            .sync(
                &self.level,
                &unloading,
                guards.clone(),
                false,
                &FxHashSet::default(),
            )
            .await
        {
            error!("Failed to save generated entities before unload: {err}");
            return;
        }
        let active = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        chunks_set.retain(|pos| {
            unloading.contains_key(pos)
                && !active.contains(pos)
                && !self.level.is_chunk_retained(pos)
        });
        if chunks_set.is_empty() {
            return;
        }
        let Some((entities_to_remove, spawn_state)) = self.detach_entities_for_unload(&chunks_set)
        else {
            // Keep the source records and registrations until the next sweep
            // can flush the changed destinations.
            return;
        };
        let mut records = entity_records(
            entities_to_remove
                .iter()
                .map(|(pos, entity)| (*pos, entity)),
        );
        for pos in &chunks_set {
            let chunk = &loaded[pos];
            store_entity_records(chunk, records.remove(pos).unwrap_or_default());
            chunk.live.store(false, Ordering::Release);
            self.level.queue_entity_tick_update(*pos);
        }
        self.generated_spawns.forget_unloaded(&chunks_set);
        drop(guards);
        drop(save_guard);
        self.finish_entity_unload((entities_to_remove, spawn_state), &chunks_set);
    }

    fn finish_entity_unload(
        self: &Arc<Self>,
        (entities_to_remove, spawn_state): UnloadedEntities,
        chunks: &FxHashSet<ChunkPos>,
    ) {
        for (_, entity) in entities_to_remove {
            let base = entity.get_entity();
            if base
                .removal_reason
                .compare_exchange(None, Some(RemovalReason::UnloadedToChunk))
                .is_ok()
            {
                base.removed.store(true, Ordering::Release);
            }
            self.entity_tracker.remove_entity(entity.as_ref(), self);
            spawn_state.remove_entity(self, entity.as_ref());
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().finish_removal(mob);
            }
        }

        for chunk_pos in chunks {
            // A new watcher or ticket may have arrived during the unload.
            if self.level.is_chunk_retained(chunk_pos) {
                if let Some(chunk) = self.level.get_entity_chunk_sync(chunk_pos) {
                    self.activate_entity_chunk(&chunk);
                }
                continue;
            }
            self.level.read_chunk_sync(chunk_pos, |chunk| {
                self.sync_block_entities_to_chunk(chunk, true);
            });
        }
    }

    pub fn schedule_block_tick(
        &self,
        block: &Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.level
            .schedule_block_tick(block, block_pos, delay, priority);
    }

    pub fn schedule_fluid_tick(
        &self,
        fluid: &'static Fluid,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.level
            .schedule_fluid_tick(fluid, block_pos, delay, priority);
    }

    pub fn is_block_tick_scheduled(&self, block_pos: &BlockPos, block: &Block) -> bool {
        self.level.is_block_tick_scheduled(block_pos, block)
    }

    /// Returns whether `(block_pos, block)` is queued to run later in the current tick
    /// (vanilla `LevelTicks.willTickThisTick`).
    pub fn will_block_tick_this_tick(&self, block_pos: &BlockPos, block: &Block) -> bool {
        tick::ChunkTickScope::is_pending(self, *block_pos, block)
    }

    pub fn is_fluid_tick_scheduled(&self, block_pos: &BlockPos, fluid: &Fluid) -> bool {
        self.level.is_fluid_tick_scheduled(block_pos, fluid)
    }

    /// Close container screens for all players who have a container open at the given block position.
    pub fn close_container_screens_at(&self, position: &BlockPos) {
        let players = self.players.load();
        for player in players.iter() {
            if player.open_container_pos.load() == Some(*position) {
                player.close_handled_screen();
            }
        }
    }

    fn active_block_entities(
        entities: &DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
        active_chunks: &TickingChunks,
    ) -> Vec<Arc<dyn BlockEntity>> {
        let mut snapshot = Vec::new();
        if entities.len() < active_chunks.area.len() {
            for chunk in entities {
                if active_chunks.contains(*chunk.key()) {
                    snapshot.extend(chunk.values().cloned());
                }
            }
        } else {
            for pos in active_chunks
                .area
                .iter()
                .filter(|&&pos| active_chunks.includes(pos))
            {
                if let Some(chunk) = entities.get(pos) {
                    snapshot.extend(chunk.values().cloned());
                }
            }
        }
        snapshot
    }

    #[cfg(test)]
    pub(crate) fn flush_block_entities(self: &Arc<Self>) {
        self.flush_changed_block_entities(|queues| queues.drain_matching(|_| true));
    }

    /// Flush only the active chunks owned by this turn, including changes made by callbacks.
    fn flush_block_entities_in<'a>(
        self: &Arc<Self>,
        chunks: impl Iterator<Item = &'a Vector2<i32>> + Clone,
    ) {
        self.flush_changed_block_entities(move |queues| queues.drain(chunks.clone()));
    }

    fn flush_changed_block_entities(
        self: &Arc<Self>,
        drain: impl Fn(&ChangeQueues) -> Vec<BlockPos>,
    ) {
        /// Rounds before the rest waits for the next tick, in case callbacks keep changing
        /// each other.
        const MAX_ROUNDS: usize = 64;
        let mut unsaved = Vec::new();
        // The chunk system can take a published chunk back for relighting, with its entities
        // still live. Marked again after the drain, so they wait for the next tick.
        let mut skipped_comparators = Vec::new();
        let mut skipped_saves = Vec::new();
        // A comparator callback can change another entity, so drain until nothing is queued.
        for _ in 0..MAX_ROUNDS {
            let mut batch = drain(&self.changed_block_entities);
            if batch.is_empty() {
                break;
            }
            // Pushed from parallel ticks, so sort for a stable update order.
            batch.sort_unstable_by_key(|pos| (pos.0.x, pos.0.z, pos.0.y));
            batch.dedup();
            for pos in batch {
                // Taken under the shard lock, so not from an entity that moved to another world.
                let taken = self
                    .block_entities
                    .get(&pos.chunk_position())
                    .and_then(|live| {
                        let be = live.get(&pos)?;
                        Some((be.clone(), be.changes()?.take_pending()))
                    });
                // Removed or unloaded since it was queued.
                let Some((be, pending)) = taken else {
                    continue;
                };
                // Vanilla `BlockEntity.setChanged` -> `Level.updateNeighbourForOutputSignal`.
                if pending.comparator {
                    if let Some(state_id) = self.get_block_state_id_if_loaded(&pos) {
                        self.update_neighbour_for_output_signal(&pos, state_id.to_block());
                    } else {
                        skipped_comparators.push(be.clone());
                    }
                }
                if pending.unsaved {
                    unsaved.push(be);
                }
            }
        }
        unsaved.sort_unstable_by_key(|be| {
            let pos = be.get_position();
            (
                pos.chunk_position().x,
                pos.chunk_position().y,
                pos.0.x,
                pos.0.z,
                pos.0.y,
            )
        });
        unsaved.dedup_by(|a, b| Arc::ptr_eq(a, b));
        // A callback can save an entity it changed.
        unsaved.retain(|be| be.is_dirty());
        for group in unsaved
            .chunk_by(|a, b| a.get_position().chunk_position() == b.get_position().chunk_position())
        {
            let chunk_pos = group[0].get_position().chunk_position();
            let written = self.level.read_chunk_sync(&chunk_pos, |chunk| {
                self.write_block_entities_to_chunk(chunk, group);
            });
            if written.is_none() {
                skipped_saves.extend_from_slice(group);
            }
        }
        for changes in skipped_comparators.iter().filter_map(|be| be.changes()) {
            changes.mark_comparator();
        }
        for changes in skipped_saves.iter().filter_map(|be| be.changes()) {
            changes.mark_unsaved();
        }
    }

    /// The saved NBT of the block entity at the position, if any.
    pub fn get_block_entity_nbt(&self, block_pos: &BlockPos) -> Option<NbtCompound> {
        self.get_block_entity(block_pos)
            .map(|be| block_entity_nbt(be.as_ref()))
    }

    /// Like [`Self::get_block_entity_nbt`], for a caller already inside `read_chunk_sync`
    /// of the chunk holding `block_pos`. Reading that chunk again could deadlock.
    pub fn get_block_entity_nbt_in_chunk(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
    ) -> Option<NbtCompound> {
        if let Some(entity) = self.get_live_block_entity(block_pos) {
            return Some(block_entity_nbt(entity.as_ref()));
        }
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(block_pos)
            .cloned()
    }

    fn weak_self(&self) -> Option<Weak<Self>> {
        self.server.upgrade().and_then(|server| {
            server
                .worlds
                .load()
                .iter()
                .find(|world| world.uuid == self.uuid)
                .map(Arc::downgrade)
        })
    }

    pub(crate) fn save_heart_link(
        &self,
        heart: &crate::block::entities::creaking_heart::CreakingHeartBlockEntity,
    ) {
        let pos = heart.get_position();
        let chunk_pos = pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            loop {
                // Read the heart outside the pending lock, as in write_block_entities_to_chunk.
                let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
                let uuid = heart.creaking_uuid();
                let mut pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if chunk.block_entity_snapshot_revision.load(Ordering::Relaxed) != revision {
                    continue;
                }
                let Some(live) = self.block_entities.get(&chunk_pos) else {
                    return;
                };
                if !live
                    .get(&pos)
                    .is_some_and(|entity| std::ptr::addr_eq(entity.as_ref(), heart))
                {
                    return;
                }
                if let Some(tag) = pending.get_mut(&pos) {
                    tag.child_tags.remove("creaking_uuid");
                    if let Some(uuid) = uuid {
                        tag.put_uuid("creaking", uuid);
                    } else {
                        tag.child_tags.remove("creaking");
                    }
                    chunk
                        .block_entity_snapshot_revision
                        .fetch_add(1, Ordering::Release);
                    chunk.mark_dirty(true);
                }
                break;
            }
        });
    }

    pub(crate) fn get_block_entity_if_chunk_loaded(&self, pos: &BlockPos) -> BlockEntityLookup {
        use pumpkin_data::block_properties::CreakingHeartLikeProperties;

        if !self.is_in_build_limit(*pos) {
            // No chunk load can provide a block entity outside the world.
            return BlockEntityLookup::Loaded(None);
        }
        let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let state = chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                )?;
                if !state.to_block().has_block_entity() {
                    return None;
                }
                self.promote_block_entity(chunk, pos).or_else(|| {
                    // A legacy protector can load a generated heart before chunk activation.
                    if state.to_block() != &Block::CREAKING_HEART
                        || !CreakingHeartLikeProperties::from_state_id(state).natural
                        || chunk
                            .pending_block_entities
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains_key(pos)
                    {
                        return None;
                    }
                    crate::block::entities::creaking_heart::recover_generated_hearts(chunk);
                    self.promote_block_entity(chunk, pos)
                })
            })
            .map_or(BlockEntityLookup::Unloaded, BlockEntityLookup::Loaded)
    }

    pub fn get_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        if let Some(entity) = self.get_live_block_entity(block_pos) {
            return Some(entity);
        }
        let chunk_pos = block_pos.chunk_position();

        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                self.promote_block_entity(chunk, block_pos)
            })
            .flatten()
    }

    fn promote_block_entity(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
    ) -> Option<Arc<dyn BlockEntity>> {
        let chunk_pos = block_pos.chunk_position();
        // Keep the saved entry locked until the live entity is installed so removal
        // cannot delete the NBT between reading and promoting it.
        let pending = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(live) = self
            .block_entities
            .get(&chunk_pos)
            .and_then(|entities| entities.get(block_pos).cloned())
        {
            return Some(live);
        }
        let nbt = pending.get(block_pos)?;
        let entity = block_entity_from_nbt(nbt)?;
        if let Some(weak) = self.weak_self() {
            entity.set_world(weak);
        }
        let mut live = self.block_entities.entry(chunk_pos).or_default();
        if let Some(entity) = live.get(block_pos) {
            return Some(entity.clone());
        }
        if let Some(custom_data) = nbt
            .get_compound("PumpkinCustomData")
            .or_else(|| nbt.get_compound("BukkitValues"))
        {
            self.custom_block_entity_data
                .insert(*block_pos, custom_data.clone());
        }
        // Attached under the shard lock, so the flush finds the entity it queues.
        if let Some(changes) = entity.changes() {
            self.changed_block_entities.attach(changes, *block_pos);
        }
        live.insert(*block_pos, entity.clone());
        let heart = entity
            .as_any()
            .is::<crate::block::entities::creaking_heart::CreakingHeartBlockEntity>();
        if !heart {
            self.track_ticking_block_entity(chunk_pos, *block_pos, &entity);
        }
        if MovingBlocks::is_moving_block(entity.as_ref()) {
            self.moving_blocks.track_restored(*block_pos);
        }
        drop(live);
        drop(pending);
        if heart {
            self.refresh_heart_ticker(chunk, *block_pos);
        }
        Some(entity)
    }

    /// Vanilla `MovingPistonBlock.getCollisionShape`, block-local: the moved block at its
    /// current offset.
    #[must_use]
    pub fn moving_piston_collision_shapes(&self, pos: &BlockPos) -> Vec<BoundingBox> {
        self.get_block_entity(pos)
            .as_deref()
            .and_then(PistonBlockEntity::from_entity)
            .map(PistonBlockEntity::collision_shapes)
            .unwrap_or_default()
    }

    /// The block entity at `block_pos` if it is live, without restoring it from the chunk.
    #[must_use]
    pub fn get_live_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        self.block_entities
            .get(&block_pos.chunk_position())
            .and_then(|entities| entities.get(block_pos).cloned())
    }

    /// Builds Bedrock block actor tags that are not represented by Java block states alone.
    pub fn bedrock_chunk_block_actors(&self, chunk: &ChunkData) -> Vec<NbtCompound> {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let live_entities: FxHashMap<_, _> = self
            .block_entities
            .get(&chunk_pos)
            .map(|entities| {
                entities
                    .iter()
                    .map(|(position, entity)| (*position, entity.clone()))
                    .collect()
            })
            .unwrap_or_default();
        // The block writer locks sections before pending NBT. Release the pending
        // lock before reading any state, including for live actors.
        let pending: Vec<_> = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(position, _)| !live_entities.contains_key(position))
            .map(|(position, nbt)| (*position, nbt.clone()))
            .collect();

        live_entities
            .iter()
            .filter_map(|(position, entity)| {
                let relative = position.chunk_relative_position();
                chunk
                    .section
                    .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
                    .and_then(|state_id| {
                        bedrock_chest_block_actor(state_id, *position)
                            .or_else(|| entity.bedrock_block_actor_data(state_id))
                    })
            })
            .chain(pending.iter().filter_map(|(position, nbt)| {
                let relative = position.chunk_relative_position();
                let state_id = chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                )?;
                bedrock_chest_block_actor(state_id, *position)
                    .or_else(|| block_entity_from_nbt(nbt)?.bedrock_block_actor_data(state_id))
            }))
            .collect()
    }

    fn pending_block_entity_nbt(
        block_entity: &dyn BlockEntity,
        block_pos: BlockPos,
        chunk_data_nbt: Option<&NbtCompound>,
    ) -> Option<NbtCompound> {
        let chunk_data_nbt = chunk_data_nbt?;
        // Spawner and vault client tags omit persistent server data.
        if matches!(
            block_entity.resource_location(),
            crate::block::entities::mob_spawner::MobSpawnerBlockEntity::ID
                | crate::block::entities::trial_spawner::TrialSpawnerBlockEntity::ID
                | crate::block::entities::vault::VaultBlockEntity::ID
        ) {
            return Some(block_entity_nbt(block_entity));
        }
        let mut full_nbt = chunk_data_nbt.clone();
        full_nbt.put_string("id", block_entity.resource_location().to_string());
        full_nbt.put_int("x", block_pos.0.x);
        full_nbt.put_int("y", block_pos.0.y);
        full_nbt.put_int("z", block_pos.0.z);
        if block_entity.has_loot_table() {
            let mut internal = NbtCompound::new();
            block_entity.write_internal(&mut internal);
            for key in ["LootTable", "LootTableSeed"] {
                if let Some(value) = internal.child_tags.remove(key) {
                    full_nbt.put(key, value);
                }
            }
        }
        Some(full_nbt)
    }

    fn refresh_heart_ticker(&self, chunk: &ChunkData, pos: BlockPos) {
        use pumpkin_data::block_properties::{CreakingHeartLikeProperties, CreakingHeartState};

        // Keep the same lock order as block replacement: section, live entities, tickers.
        chunk.section.with_blocks(|sections| {
            let y = (pos.0.y - chunk.section.min_y) as usize;
            let Some(section) = sections.get(y / pumpkin_world::chunk::CHUNK_WIDTH) else {
                return;
            };
            let local = pos.section_relative_position();
            let state = section.get(local.x as usize, local.y as usize, local.z as usize);
            if state.to_block() != &Block::CREAKING_HEART {
                return;
            }
            let chunk_pos = pos.chunk_position();
            if let Some(live) = self.block_entities.get(&chunk_pos)
                && let Some(entity) = live.get(&pos)
            {
                if CreakingHeartLikeProperties::from_state_id(state).creaking_heart_state
                    == CreakingHeartState::Uprooted
                {
                    self.untrack_ticking_block_entity(chunk_pos, &pos);
                } else {
                    self.track_ticking_block_entity(chunk_pos, pos, entity);
                }
            }
        });
    }

    fn track_ticking_block_entity(
        &self,
        chunk_pos: Vector2<i32>,
        block_pos: BlockPos,
        block_entity: &Arc<dyn BlockEntity>,
    ) {
        if block_entity.is_ticking() {
            self.ticking_block_entities
                .entry(chunk_pos)
                .or_default()
                .insert(block_pos, block_entity.clone());
        } else {
            self.untrack_ticking_block_entity(chunk_pos, &block_pos);
        }
    }

    fn untrack_ticking_block_entity(&self, chunk_pos: Vector2<i32>, block_pos: &BlockPos) {
        let removed = self
            .ticking_block_entities
            .get_mut(&chunk_pos)
            .is_some_and(|mut live| live.remove(block_pos).is_some());
        if removed {
            self.ticking_block_entities
                .remove_if(&chunk_pos, |_, entities| entities.is_empty());
        }
    }

    pub fn add_block_entity(&self, block_entity: Arc<dyn BlockEntity>) {
        if let Some(weak) = self.weak_self() {
            // Only live NBT applications resolve sign text. Pending chunk entities
            // load their text before receiving a level in vanilla.
            if let Some(sign) = crate::block::entities::sign::SignEntityRef::from_block_entity(
                block_entity.as_ref(),
            ) {
                sign.resolve_lines(&weak);
            }
            block_entity.set_world(weak);
        }
        let block_pos = block_entity.get_position();
        let chunk_pos = block_pos.chunk_position();
        let revision = self.block_entity_snapshot_revision(chunk_pos);
        let block_entity_nbt = block_entity.chunk_data_nbt();
        let pending_nbt = Self::pending_block_entity_nbt(
            block_entity.as_ref(),
            block_pos,
            block_entity_nbt.as_ref(),
        );

        self.broadcast_block_entity_update(chunk_pos, block_pos, block_entity.as_ref());

        let state = self.get_block_state(&block_pos);
        if let Some(data) = bedrock_chest_block_actor(state.id, block_pos)
            .or_else(|| block_entity.bedrock_block_actor_data(state.id))
        {
            self.broadcast_to_chunk_bedrock(chunk_pos, &CBlockActorData::new(block_pos, data));
        }

        // Track after the insert: the moving block tick drops tracked positions it can't find.
        let moving = MovingBlocks::is_moving_block(block_entity.as_ref());
        let mut live = self.block_entities.entry(chunk_pos).or_default();
        let heart = state.id.to_block() == &Block::CREAKING_HEART;
        if !heart {
            self.track_ticking_block_entity(chunk_pos, block_pos, &block_entity);
        }
        // Attached under the shard lock, so the flush finds the entity it queues.
        if let Some(changes) = block_entity.changes() {
            self.changed_block_entities.attach(changes, block_pos);
        }
        let source = block_entity.clone();
        live.insert(block_pos, block_entity);
        if moving {
            self.moving_blocks.track(block_pos);
        }
        drop(live);
        if heart {
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                self.refresh_heart_ticker(chunk, block_pos);
            });
        }

        if let Some(full_nbt) = pending_nbt {
            self.store_block_entity_nbt(block_pos, &full_nbt, Some((&source, revision)));
        } else {
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                chunk.mark_dirty(true);
            });
        }
    }

    pub fn add_block_entity_nbt(&self, block_pos: BlockPos, nbt: &NbtCompound) {
        self.store_block_entity_nbt(block_pos, nbt, None);
    }

    fn block_entity_snapshot_revision(&self, chunk_pos: Vector2<i32>) -> Option<u64> {
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            chunk.block_entity_snapshot_revision.load(Ordering::Acquire)
        })
    }

    /// `source` is the live entity that `nbt` was read from, with the chunk's
    /// [`Self::block_entity_snapshot_revision`] from before the read.
    fn store_block_entity_nbt(
        &self,
        block_pos: BlockPos,
        nbt: &NbtCompound,
        source: Option<(&Arc<dyn BlockEntity>, Option<u64>)>,
    ) {
        let chunk_pos = block_pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A listener or a concurrent removal can detach the entity during serialization.
            if let Some((entity, _)) = source
                && !self
                    .get_live_block_entity(&block_pos)
                    .is_some_and(|live| Arc::ptr_eq(&live, entity))
            {
                return;
            }
            pending.insert(block_pos, nbt.clone());
            let previous = chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            chunk.mark_dirty(true);
            // A save since the read may have written newer NBT and cleared the flag: save again.
            if let Some((entity, revision)) = source
                && revision != Some(previous)
                && let Some(changes) = entity.changes()
            {
                changes.mark_unsaved();
            }
            self.pending_block_entity_migrations.push(chunk_pos);
        });
    }

    fn remove_empty_block_entity_chunk(&self, chunk: Vector2<i32>) {
        // Keep the live shard locked so a concurrent attach cannot lose its new queue.
        self.block_entities.remove_if(&chunk, |_, entities| {
            if !entities.is_empty() {
                return false;
            }
            self.changed_block_entities.remove_chunk(chunk);
            true
        });
    }

    pub fn remove_block_entity(&self, block_pos: &BlockPos) {
        let chunk_pos = block_pos.chunk_position();
        let remove_live = || {
            let detached = self
                .block_entities
                .get_mut(&chunk_pos)
                .and_then(|mut live| {
                    let removed = live.remove(block_pos);
                    if removed.as_ref().is_some_and(|entity| entity.is_ticking()) {
                        self.untrack_ticking_block_entity(chunk_pos, block_pos);
                    }
                    removed
                });
            if detached.is_some() {
                self.remove_empty_block_entity_chunk(chunk_pos);
            }
            detached
        };
        // The NBT copy also serves lazy loading; leaving it revives removed entities.
        let detached = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let mut pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = remove_live();
                let removed_pending = pending.remove(block_pos).is_some();
                if removed.is_some() || removed_pending {
                    self.custom_block_entity_data.remove(block_pos);
                    chunk.mark_dirty(true);
                }
                removed
            })
            .unwrap_or_else(|| {
                let removed = remove_live();
                if removed.is_some() {
                    self.custom_block_entity_data.remove(block_pos);
                }
                removed
            });
        if let Some(entity) = detached {
            entity.set_removed(self);
        }
        self.moving_blocks.untrack(block_pos);
    }

    /// Makes the saved moving blocks of a loaded chunk live in any range, like vanilla
    /// `registerAllBlockEntitiesAfterLevelLoad`, so they also finish in the ring.
    fn restore_moving_blocks(&self, chunk_pos: Vector2<i32>) {
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter(|(_, nbt)| nbt.get_string("id") == Some(PistonBlockEntity::ID))
                    .map(|(pos, _)| *pos)
                    .collect()
            })
            .unwrap_or_default();
        for pos in positions {
            self.get_block_entity(&pos);
        }
    }

    fn migrate_pending_block_entities(&self, chunk_pos: Vector2<i32>) {
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .keys()
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        for pos in positions {
            let already_loaded = self
                .block_entities
                .get(&chunk_pos)
                .is_some_and(|m| m.contains_key(&pos));
            if !already_loaded && let Some(entity) = self.get_block_entity(&pos) {
                self.update_block_entity(&entity);
            }
        }
    }

    /// Refresh the chunk snapshot without sending a second packet for a queued block update.
    pub(crate) fn refresh_block_entity_nbt(&self, block_entity: &Arc<dyn BlockEntity>) {
        let block_pos = block_entity.get_position();
        let chunk_pos = block_pos.chunk_position();
        let revision = self.block_entity_snapshot_revision(chunk_pos);
        let block_entity_nbt = block_entity.chunk_data_nbt();
        if let Some(full_nbt) = Self::pending_block_entity_nbt(
            block_entity.as_ref(),
            block_pos,
            block_entity_nbt.as_ref(),
        ) {
            self.store_block_entity_nbt(block_pos, &full_nbt, Some((block_entity, revision)));
        } else {
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                chunk.mark_dirty(true);
            });
        }
    }

    fn broadcast_block_entity_update(
        &self,
        chunk_pos: Vector2<i32>,
        block_pos: BlockPos,
        block_entity: &dyn BlockEntity,
    ) {
        let Some(nbt) = block_entity.update_packet_nbt() else {
            return;
        };
        match pumpkin_nbt::Nbt::from(nbt).try_write_unnamed() {
            Ok(bytes) => {
                self.broadcast_to_chunk(
                    chunk_pos,
                    &CBlockEntityData::new(
                        block_pos,
                        VarInt(block_entity.get_id() as i32),
                        bytes.as_ref().into(),
                    ),
                );
            }
            Err(error) => {
                error!("Failed to serialize block entity update at {block_pos:?}: {error}");
            }
        }
    }

    pub fn update_block_entity(&self, block_entity: &Arc<dyn BlockEntity>) {
        let block_pos = block_entity.get_position();
        let chunk_pos = block_pos.chunk_position();

        self.broadcast_block_entity_update(chunk_pos, block_pos, block_entity.as_ref());

        self.refresh_block_entity_nbt(block_entity);
        let state = self.get_block_state(&block_pos);
        if let Some(data) = bedrock_chest_block_actor(state.id, block_pos)
            .or_else(|| block_entity.bedrock_block_actor_data(state.id))
        {
            self.broadcast_to_chunk_bedrock(chunk_pos, &CBlockActorData::new(block_pos, data));
        }
    }

    pub fn spawn_structure_entity(
        self: &Arc<Self>,
        nbt: NbtCompound,
        biome: Option<&'static Biome>,
        finalize: bool,
    ) {
        if let Some(entity) = self.prepare_structure_entity(nbt, biome, finalize) {
            self.spawn_entity(entity);
        }
    }

    fn prepare_structure_entity(
        self: &Arc<Self>,
        mut nbt: NbtCompound,
        biome: Option<&'static Biome>,
        finalize: bool,
    ) -> Option<Arc<dyn EntityBase>> {
        nbt.child_tags.remove("UUID");
        let explicit_variant = nbt.get_string("variant").map(ToString::to_string);
        if let Some(entity) = load_static_entity_from_nbt(&nbt, Vector3::default(), self) {
            if finalize && let Some(mob) = entity.get_mob() {
                let biome =
                    biome.unwrap_or_else(|| self.get_biome(&entity.get_entity().block_pos.load()));
                // Apply worldgen biome before `finalize_spawn` for one-shot biome mobs
                // (e.g. Villager) and after for mobs whose `finalize_spawn` reads `world.get_biome`
                // on an unloaded chunk.
                mob.finalize_spawn_in_biome(biome);
                mob.finalize_spawn(
                    self,
                    crate::entity::mob::spawn::EntitySpawnReason::Structure,
                    None,
                );
                mob.finalize_spawn_in_biome(biome);
                if let Some(variant) = explicit_variant.as_deref() {
                    mob.mob_set_variant_name(variant);
                }
            }
            return Some(entity);
        }
        None
    }
}

#[cfg(test)]
fn natural_spawn_chunk_count(player_chunks: impl Iterator<Item = Vector2<i32>>) -> i32 {
    NaturalSpawnChunkCache::default().count(player_chunks.collect())
}

#[derive(Default)]
struct NaturalSpawnChunkCache {
    player_chunks: Vec<Vector2<i32>>,
    watcher_counts: FxHashMap<Vector2<i32>, u32>,
}

impl NaturalSpawnChunkCache {
    fn count(&mut self, mut player_chunks: Vec<Vector2<i32>>) -> i32 {
        player_chunks.sort_unstable_by_key(|pos| (pos.x, pos.y));
        player_chunks.dedup();
        if self.player_chunks != player_chunks {
            let offsets = pumpkin_data::chunk_view_lut::get_chebyshev_square(
                natural_spawner::SPAWN_DISTANCE_CHUNK,
            );
            let mut i = 0;
            let mut j = 0;
            while i < self.player_chunks.len() || j < player_chunks.len() {
                let cmp = match (self.player_chunks.get(i), player_chunks.get(j)) {
                    (Some(a), Some(b)) => (a.x, a.y).cmp(&(b.x, b.y)),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => break,
                };
                match cmp {
                    std::cmp::Ordering::Equal => {
                        i += 1;
                        j += 1;
                    }
                    std::cmp::Ordering::Less => {
                        let old = self.player_chunks[i];
                        for &(dx, dz) in offsets {
                            let pos = old.add_raw(i32::from(dx), i32::from(dz));
                            if let std::collections::hash_map::Entry::Occupied(mut entry) =
                                self.watcher_counts.entry(pos)
                            {
                                *entry.get_mut() -= 1;
                                if *entry.get() == 0 {
                                    entry.remove();
                                }
                            }
                        }
                        i += 1;
                    }
                    std::cmp::Ordering::Greater => {
                        let new = player_chunks[j];
                        for &(dx, dz) in offsets {
                            let pos = new.add_raw(i32::from(dx), i32::from(dz));
                            *self.watcher_counts.entry(pos).or_default() += 1;
                        }
                        j += 1;
                    }
                }
            }
            self.player_chunks = player_chunks;
        }
        self.watcher_counts.len() as i32
    }
}

/// Vanilla `ServerChunkCache.tickChunks` gates persistent categories on game
/// time, so daylight changes do not shift the 400-tick schedule.
fn spawn_persistent(world: &World) -> bool {
    world.get_world_age() % 400 == 0
}

fn spawn_list_for_tick(
    spawn_passives: bool,
    spawn_state: &SpawnState,
    spawn_mobs: bool,
    spawn_enemies: bool,
) -> Vec<&'static MobCategory> {
    let spawn_passives = spawn_passives && spawn_mobs;
    natural_spawner::get_filtered_spawning_categories(
        spawn_state,
        spawn_mobs,
        spawn_enemies,
        spawn_passives,
    )
}

/// Registers before clearing dirty flags and stays registered through snapshot publication.
struct BlockEntitySave<'a>(&'a ChunkData);

impl<'a> BlockEntitySave<'a> {
    fn start(chunk: &'a ChunkData) -> Self {
        chunk
            .block_entity_saves_in_flight
            .fetch_add(1, Ordering::AcqRel);
        Self(chunk)
    }
}

impl Drop for BlockEntitySave<'_> {
    fn drop(&mut self) {
        self.0
            .block_entity_saves_in_flight
            .fetch_sub(1, Ordering::Release);
    }
}

fn saving_vehicle(entity: &dyn EntityBase) -> Option<Arc<dyn EntityBase>> {
    entity
        .get_entity()
        .get_vehicle()
        .filter(|vehicle| vehicle.get_player().is_none() && !vehicle.get_entity().is_removed())
}

fn is_saved_as_passenger(entity: &dyn EntityBase) -> bool {
    saving_vehicle(entity).is_some()
}

fn saved_chunk_pos(entity: &dyn EntityBase) -> Vector2<i32> {
    saving_vehicle(entity).map_or_else(
        || entity.get_entity().chunk_pos.load(),
        |vehicle| saved_chunk_pos(vehicle.as_ref()),
    )
}

fn entity_records<'a>(
    entities: impl Iterator<Item = (ChunkPos, &'a Arc<dyn EntityBase>)>,
) -> FxHashMap<ChunkPos, Vec<NbtCompound>> {
    let mut groups = FxHashMap::<_, Vec<_>>::default();
    for (pos, entity) in entities {
        if entity.get_entity().is_removed() || is_saved_as_passenger(entity.as_ref()) {
            continue;
        }
        let mut nbt = NbtCompound::new();
        entity.write_nbt(&mut nbt);
        groups.entry(pos).or_default().push(nbt);
    }
    groups
}

fn store_entity_records(chunk: &SyncEntityChunk, records: Vec<NbtCompound>) {
    let live = chunk.live.load(Ordering::Acquire);
    if !live && records.is_empty() {
        return;
    }
    let mut data = chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    merge_entity_records(&mut data, live, records);
    chunk.mark_dirty(true);
}

/// A live chunk's records were already spawned, so `fresh` replaces them. Otherwise the
/// records are the only copy of unspawned entities, so they stay and are only replaced by UUID.
fn merge_entity_records(data: &mut Vec<NbtCompound>, live: bool, fresh: Vec<NbtCompound>) {
    if live {
        *data = fresh;
        return;
    }

    for record in fresh {
        if let Some(uuid) = record.get_uuid("UUID") {
            data.retain(|existing| existing.get_uuid("UUID") != Some(uuid));
        }
        data.push(record);
    }
}

fn block_entity_nbt(block_entity: &dyn BlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    block_entity.write_internal(&mut nbt);
    nbt
}

#[cfg(test)]
mod tests;
