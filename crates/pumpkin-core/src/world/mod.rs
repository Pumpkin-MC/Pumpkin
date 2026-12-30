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

use crate::block::blocks::beehive::BeehiveBlock;
use crate::block::blocks::infested::InfestedBlock;
use crate::block::entities::beacon::BeaconBlockEntity;
use crate::block::entities::command_block::CommandBlockEntity;
use crate::block::entities::decorated_pot::DecoratedPotBlockEntity;
use crate::block::entities::piston::PistonBlockEntity;
use crate::block::entities::potent_sulfur::PotentSulfurBlockEntity;
use crate::block::entities::{BlockEntity, block_entity_from_nbt};
use crate::world::redstone::moving_blocks::MovingBlocks;
use crossbeam::channel::Receiver;
use dashmap::DashMap;
use pumpkin_data::chunk::Biome;
use pumpkin_data::item::{BedrockItem, BedrockItemVersion};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::poi_type::PoiType;
use pumpkin_protocol::bedrock::client::item_registry::{CItemRegistry, ItemData};
use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
use pumpkin_protocol::bedrock::client::{
    CBiomeDefinitionList, CJigsawStructureData, CUpdateBlock, CVoxelShapes,
    block_actor_data::CBlockActorData,
};
use pumpkin_protocol::bedrock::network_item::NetworkItemDescriptor;
use pumpkin_world::generation::entity::{GeneratedEntity, GenerationSpawn};
use pumpkin_world::generation::proto_chunk::GenerationCache;
use pumpkin_world::level::SyncEntityChunk;
use pumpkin_world::poi::{PoiStorage, SectionPos};
use pumpkin_world::region::{RegionDirectory, RegionMember};
use pumpkin_world::world_info::data_files::{read_forced_chunks, read_raids};
use rayon::prelude::*;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::{collections::HashMap, sync::atomic::Ordering};
use tracing::{debug, error, info, trace, warn};

pub mod chunks;
pub use chunks::{chunker, generation_cache};
pub mod entities;
pub(crate) use entities::EntityIndex;
pub use entities::{entity_islands, entity_tracker};
mod block_update;
#[cfg(test)]
mod boat_dismount_sync_tests;
#[cfg(test)]
pub(crate) mod boat_vehicle_tests;
mod broadcast;
mod collision;
mod effects;
mod entity_persistence;
pub mod explosion;
pub mod game_event;
mod info;
#[cfg(test)]
mod item_inventory_tests;
#[cfg(test)]
mod jukebox_vehicle_tests;
#[cfg(test)]
mod minecart_placement_tests;
mod plugin_events;
mod raycast;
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
use crate::{
    block::{OnScheduledTickArgs, registry::BlockRegistry},
    command::client_suggestions,
    entity::{
        Entity, EntityBase, PassengerTree, RemovalReason,
        player::Player,
        r#type::{
            load_entity_from_nbt, load_saved_entities, load_static_entity_from_nbt,
            self_and_passengers,
        },
    },
    error::PumpkinError,
    net::{ClientPlatform, bedrock::BedrockClient, java::JavaClient},
    plugin::{
        block::block_break::BlockBreakEvent,
        player::{
            player_change_world::PlayerChangeWorldEvent, player_join::PlayerJoinEvent,
            player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent,
        },
    },
    server::Server,
};
use arc_swap::ArcSwap;
use border::Worldborder;
use bytes::BufMut;
use chunks::active_chunks::{ActiveChunkTracker, ActivePlayerArea, TickingChunks};
pub use explosion::{
    BlockInteraction, DefaultExplosionDamageCalculator, Explosion, ExplosionDamageCalculator,
    ExplosionInteraction, SimpleExplosionDamageCalculator,
};
use pumpkin_config::BasicConfiguration;
use pumpkin_data::block_properties::is_air;
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::MobCategory;
use pumpkin_data::fluid::FluidState;
use pumpkin_data::noise_settings::NoiseSettings;
use pumpkin_data::{
    Block, BlockStateId, entity::EntityType, fluid::Fluid, item_stack::ItemStack, world::WorldEvent,
};
use pumpkin_data::{BlockDirection, BlockState, translation};
use pumpkin_inventory::Clearable;
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_nbt::{compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use pumpkin_protocol::bedrock::client::set_actor_data::{
    CCreakingPropertySchema, CSetActorData, PropertySyncData,
};
use pumpkin_protocol::bedrock::client::start_game::{
    BlockProperty, CStartGame, ServerTelemetryData,
};
use pumpkin_protocol::java::client::play::{
    CBlockUpdate, CRespawn, CSetBlockDestroyStage, CWorldEvent, PlayerSpawnData,
};
use pumpkin_protocol::java::client::play::{
    CPlayerSpawnPosition, CRecipeBookAdd, CRecipeBookSettings, CSystemChatMessage,
};
use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
use pumpkin_protocol::{
    bedrock::client::{
        block_event::CBlockEvent as CBedrockBlockEvent,
        creative_content::{
            CCreativeContent, CreativeCategory, CreativeGroupInfoPayload, CreativeItemEntryPayload,
        },
        player_list::CPlayerList,
        remove_actor::CRemoveActor,
        start_game::{Experiments, GamePublishSetting, LevelSettings},
        update_attributes::{AttributeData, CUpdateAttributes},
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    java::{
        self,
        client::play::{
            CBlockEntityData, CGameEvent, CLogin, CMultiBlockUpdate, CPlayerInfoUpdate,
            CRemoveEntities, CRemovePlayerInfo, CSetSelectedSlot, GameEvent, InitChat,
            PlayerAction, PlayerInfoFlags,
        },
    },
};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CBlockEvent, CSetEquipment},
};
use pumpkin_util::resource_location::ResourceLocation;
use pumpkin_util::text::{TextComponent, color::NamedColor};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_util::{
    Difficulty,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};
use pumpkin_util::{
    math::{position::chunk_section_from_pos, vector2::Vector2},
    random::{get_seed, legacy_rand::LegacyRand},
};
use pumpkin_world::tick::ActiveChunks;
use pumpkin_world::world::{GetBlockError, WorldPortalExt};
use pumpkin_world::{
    CURRENT_BEDROCK_MC_VERSION, biome,
    chunk::{io::Dirtiable, palette::bedrock_water_state},
};
use pumpkin_world::{chunk::ChunkData, chunk_system::ChunkPos, world::BlockAccessor};
use pumpkin_world::{
    level::{ChunkSaveHook, Level},
    tick::{TickPriority, order},
};
pub use pumpkin_world::{world::BlockFlags, world_info::LevelData};
use rand::seq::{IndexedRandom, SliceRandom};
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

use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::world::natural_spawner::{SpawnState, spawn_for_chunk};
use crate::world::players::player_touch::{pickup_body, touch_entities};
use pumpkin_world::chunk::ChunkHeightmapType;
use uuid::Uuid;
use weather::Weather;

type EntitySnapshots = FxHashMap<Vector2<i32>, Vec<(PassengerTree, NbtCompound)>>;

pub(crate) struct VehicleReservation<'a> {
    world: &'a World,
    id: Uuid,
    _reservation: entities::entity_index::PendingUuidGuard<'a>,
}

impl VehicleReservation<'_> {
    pub(crate) fn publish(self, entity: &Arc<dyn EntityBase>) -> bool {
        entity.get_entity().entity_uuid == self.id
            && self.world.publish_reserved_entity(entity, None)
    }
}

struct PreparedEntities<'a> {
    destinations: pumpkin_world::level::EntityChunkDestinations<'a>,
    preserved: crate::data::player_server::VehicleSnapshot,
}

#[derive(Default)]
struct IncompleteSnapshots {
    busy: FxHashSet<Vector2<i32>>,
    refused: FxHashSet<Vector2<i32>>,
}

impl IncompleteSnapshots {
    fn contains(&self, pos: Vector2<i32>) -> bool {
        self.busy.contains(&pos) || self.refused.contains(&pos)
    }
}

pub(crate) const MAX_LIGHT_LEVEL: u8 = 15;
pub(crate) const POI_TYPE_TEST_INSTANCE: &str = "minecraft:test_instance";
/// Vanilla `ServerLevel.runBlockEvents` broadcast range.
const BLOCK_EVENT_RANGE: f64 = 64.0;
const PRECIPITATION_CHANCE: i64 = 48;
pub const MOON_BRIGHTNESS_PER_PHASE: [f32; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

const fn bedrock_dimension_id(dimension: &Dimension) -> i32 {
    match dimension.minecraft_name.as_bytes() {
        b"minecraft:the_nether" => 1,
        b"minecraft:the_end" => 2,
        _ => 0,
    }
}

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
            if let Some(player) = passenger.get_player() {
                // Players already ran their gameplay tick in the player phase.
                crate::entity::tick_player_passenger(vehicle, player);
            } else {
                let active = ticking.contains(&rider.entity_id);
                if active {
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
            tick_passengers(passenger.as_ref(), ticking, server, context)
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
    spawnable_chunks: i32,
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

pub(crate) struct VehicleRideStart {
    player: Arc<Player>,
    position: Vector3<f64>,
    endpoint: Arc<OnceLock<Vector3<f64>>>,
    attachment: u64,
    statistic: pumpkin_data::statistic::CustomStatistic,
}

pub(crate) enum VehiclePlacementError {
    SpawnVetoed,
    UuidUnavailable,
    CommitRejected,
}

#[derive(Clone, Copy)]
enum ActivationWait {
    Chunk,
    Uuid(Uuid),
}

struct PendingMount {
    cause: TeleportCause,
    seat: crate::entity::TransferredSeat,
    player: Weak<Player>,
    teleport_id: i32,
    revision: crate::entity::PassengerRevision,
}

/// Prevent chunk cleanup from retiring the source instance of a queued move.
/// A weak reference lets explicit removal and shutdown proceed normally.
pub(crate) struct TransferPin(Weak<dyn EntityBase>);

impl TransferPin {
    pub(crate) fn new(entity: &Arc<dyn EntityBase>) -> Self {
        entity
            .get_entity()
            .transfer_pins
            .fetch_add(1, Ordering::AcqRel);
        Self(Arc::downgrade(entity))
    }
}

impl Drop for TransferPin {
    fn drop(&mut self) {
        if let Some(entity) = self.0.upgrade() {
            entity
                .get_entity()
                .transfer_pins
                .fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// A portal crossing waiting for access to the source and destination.
///
/// The world looks up the entity by ID when it processes the crossing.
/// If the entity has left the world in the meantime, the request is discarded.
struct PendingPortalTeleport {
    _source: TransferPin,
    revision: u64,
    destination: Option<Arc<pumpkin_world::level::FetchTicket>>,
    entity_id: i32,
    cause: TeleportCause,
    transition: portal::PortalDestination,
}

// A removed carrier may have no live chunk or registered root until its
// drops spawn. A hopper search, in contrast, can overlap an empty neighbor.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum CargoScope {
    PendingDrop(Vector2<i32>),
    Drop(Vector2<i32>),
    Hopper(Vector2<i32>),
}

impl CargoScope {
    const fn pos(self) -> Vector2<i32> {
        match self {
            Self::PendingDrop(pos) | Self::Drop(pos) | Self::Hopper(pos) => pos,
        }
    }
}

// Full saves and chunk unloads serialize captures with dimension_data_save_lock.
// Remember even transfers that begin and end between two entity serializations.
#[derive(Default)]
struct CargoActivity {
    active: FxHashMap<CargoScope, usize>,
    capturing: Option<FxHashSet<CargoScope>>,
}

pub(crate) struct CargoClaim {
    activity: Arc<std::sync::Mutex<CargoActivity>>,
    chunks: Vec<CargoScope>,
}

impl Drop for CargoClaim {
    fn drop(&mut self) {
        let mut activity = self
            .activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in &self.chunks {
            if let Some(count) = activity.active.get_mut(pos) {
                *count -= 1;
                if *count == 0 {
                    activity.active.remove(pos);
                }
            }
        }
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
    pub entities: ArcSwap<Vec<Arc<dyn EntityBase>>>,
    pub(crate) entity_index: Arc<EntityIndex>,
    generated_spawns: GeneratedSpawns,
    island_schedule: std::sync::Mutex<entity_islands::Schedule>,
    pub(crate) riding_link_commits: std::sync::Mutex<()>,
    /// Keeps entity registration and region membership updates in sync.
    entity_registrations: std::sync::Mutex<FxHashMap<uuid::Uuid, i32>>,
    pub(crate) random: std::sync::Mutex<LegacyRand>,
    /// The server's scoreboard. Every world shares it, as vanilla's `ServerLevel.getScoreboard`
    /// returns the server's.
    pub scoreboard: Arc<std::sync::Mutex<Scoreboard>>,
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
    pending_portal_teleports: crossbeam::queue::SegQueue<PendingPortalTeleport>,
    pending_mounts: crossbeam::queue::SegQueue<PendingMount>,
    cargo_activity: Arc<std::sync::Mutex<CargoActivity>>,
    pub(crate) pending_vehicle_drops: crossbeam::queue::SegQueue<
        crate::entity::vehicle::minecart::container::PendingVehicleDrops,
    >,
    portal_tickets: std::sync::Mutex<FxHashMap<Vector2<i32>, i64>>,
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
    dimension_data_save_lock: tokio::sync::Mutex<()>,
    /// Transfers hold read access through publication. Closure takes exclusive
    /// access before the last snapshot and permanently disables admission.
    pub(crate) transfers_open: tokio::sync::RwLock<bool>,
    #[cfg(test)]
    before_entity_capture: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_entity_capture: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_entity_detach: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) before_checkpoint_flush: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) fail_checkpoint_after_write: std::sync::atomic::AtomicBool,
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
    regional_ticks: tokio::sync::Mutex<tick::RegionalTicks>,
    chunk_tick_batches: DashMap<Option<pumpkin_scheduler::RegionRoute>, tick::ChunkTickBatch>,
}

#[derive(Clone, Copy)]
pub(crate) enum BlockBreakingProgress {
    Start { stage: i32, speed: f32 },
    Update { stage: i32, speed: Option<f32> },
    Stop,
}

impl PartialEq for World {
    fn eq(&self, other: &Self) -> bool {
        self.uuid == other.uuid
    }
}

impl Eq for World {}

struct BlockChange {
    previous: BlockStateId,
    outgoing_entity: Option<Arc<dyn BlockEntity>>,
}

fn detach_before_callbacks(old: &Block, new: &Block) -> bool {
    old == &Block::CREAKING_HEART
        || old == &Block::SCULK_SHRIEKER
        || old == &Block::DECORATED_POT
        // A moving block must not be saved without its entity.
        || old == &Block::MOVING_PISTON
        || (old.has_block_entity() && old.block_entity_type == new.block_entity_type)
}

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

    const TAB_LIST_ADD_FLAGS: u8 = PlayerInfoFlags::ADD_PLAYER.bits()
        | PlayerInfoFlags::UPDATE_LISTED.bits()
        | PlayerInfoFlags::UPDATE_GAME_MODE.bits()
        | PlayerInfoFlags::UPDATE_LATENCY.bits()
        | PlayerInfoFlags::UPDATE_DISPLAY_NAME.bits()
        | PlayerInfoFlags::UPDATE_LIST_PRIORITY.bits()
        | PlayerInfoFlags::UPDATE_HAT.bits();

    pub async fn get_block_state_id_async(&self, position: &BlockPos) -> BlockStateId {
        if !self.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }

        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level
            .get_or_fetch_chunk(chunk_coordinate, |chunk| {
                chunk
                    .section
                    .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
                    .unwrap_or(Block::AIR.default_state.id)
            })
            .await
    }

    pub async fn get_block_state_async(&self, position: &BlockPos) -> &'static BlockState {
        let id = self.get_block_state_id_async(position).await;
        BlockState::from_id(id)
    }

    pub async fn get_heightmap_height_async(
        &self,
        height_map: ChunkHeightmapType,
        x: i32,
        z: i32,
    ) -> i32 {
        let chunk_pos = Vector2::new(x >> 4, z >> 4);
        self.level
            .get_or_fetch_chunk(chunk_pos, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(height_map, x, z, self.min_y)
            })
            .await
    }

    fn activate_forced_chunks(level: &Level, forced_chunks: &FxHashSet<Vector2<i32>>) {
        let mut chunk_loading = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &pos in forced_chunks {
            chunk_loading.add_force_ticket(pos);
        }
        chunk_loading.send_change();
        drop(chunk_loading);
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
        Self::activate_forced_chunks(&level, &forced_chunks);

        Self {
            uuid: Uuid::new_v4(),
            entity_index: Arc::new(EntityIndex::new(level.regions().clone())),
            level,
            level_info,
            metadata_save: Arc::default(),
            players: ArcSwap::new(Arc::new(Vec::new())),
            players_in_credits: ArcSwap::new(Arc::new(Vec::new())),
            entities: ArcSwap::new(Arc::new(Vec::new())),
            generated_spawns: GeneratedSpawns::default(),
            island_schedule: std::sync::Mutex::default(),
            riding_link_commits: std::sync::Mutex::default(),
            entity_registrations: std::sync::Mutex::default(),
            random: std::sync::Mutex::new(LegacyRand::from_seed(get_seed())),
            scoreboard,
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
            cargo_activity: Arc::default(),
            pending_vehicle_drops: crossbeam::queue::SegQueue::new(),
            poi_chunk_receiver,
            pending_poi_scans: crossbeam::queue::SegQueue::new(),
            wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner::default(),
            patrol_spawner: patrol_spawner::PatrolSpawner::default(),
            phantom_spawner: phantom_spawner::PhantomSpawner::default(),
            cat_spawner: cat_spawner::CatSpawner::default(),
            village_siege: village_siege::VillageSiege::default(),
            raids: std::sync::Mutex::new(raids),
            raids_tick_lock: std::sync::Mutex::new(()),
            #[cfg(test)]
            before_entity_capture: std::sync::Mutex::default(),
            #[cfg(test)]
            after_entity_capture: std::sync::Mutex::default(),
            #[cfg(test)]
            after_entity_detach: std::sync::Mutex::default(),
            #[cfg(test)]
            before_checkpoint_flush: std::sync::Mutex::default(),
            #[cfg(test)]
            fail_checkpoint_after_write: std::sync::atomic::AtomicBool::new(false),
            dimension_data_save_lock: tokio::sync::Mutex::new(()),
            transfers_open: tokio::sync::RwLock::new(true),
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
            regional_ticks: tokio::sync::Mutex::default(),
        }
    }

    // Loading a neighbor can let water flow from a vein outside simulation distance.
    fn pending_generation_chunks(
        &self,
        loaded: impl IntoIterator<Item = ChunkPos>,
    ) -> Vec<Arc<ChunkData>> {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        let mut owners = FxHashSet::default();
        // Drain before processing, so a competing writer costs at most one retry per tick.
        while let Some(owner) = self.generation_retries.pop() {
            owners.insert(owner);
        }
        for pos in loaded {
            for x in pos.x - 1..=pos.x + 1 {
                for z in pos.y - 1..=pos.y + 1 {
                    owners.insert(ChunkPos::new(x, z));
                }
            }
        }
        // Release the chunk map guard before checking the pending work.
        owners
            .into_iter()
            .filter_map(|owner| self.level.read_chunk_sync(&owner, Arc::clone))
            .filter(|chunk| {
                let data = chunk
                    .custom_data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                data.child_tags.contains_key(VeinRules::PENDING_VEINS)
                    || data.child_tags.contains_key(
                        pumpkin_world::generation::proto_chunk::ProtoChunk::POST_PROCESSING,
                    )
            })
            .collect()
    }

    fn finish_generated_blocks(self: &Arc<Self>, chunks: Vec<Arc<ChunkData>>) {
        if chunks.is_empty() {
            return;
        }
        let Some(water) = self.block_registry.get_pumpkin_fluid(Fluid::WATER.id) else {
            return;
        };
        for chunk in chunks {
            self.post_process_generation(&chunk);
            self.finish_chunk_veins(&chunk, |pos| {
                water.on_scheduled_tick(self, &Fluid::WATER, &pos);
            });
        }
    }

    fn finish_chunk_veins(self: &Arc<Self>, chunk: &Arc<ChunkData>, tick_water: impl Fn(BlockPos)) {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        // The tick and /forceload can both consume load notices, so only
        // copy the queue once this chunk is reserved.
        let data = || {
            chunk
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let Some(_owner) = self.level.reserve_vein_owner(chunk) else {
            // Another flow may be using this owner as its outlet.
            self.generation_retries
                .push(ChunkPos::new(chunk.x, chunk.z));
            return;
        };
        let (mut pending, mut ticked) = {
            let data = data();
            let Some(pending) = data.get_long_array(VeinRules::PENDING_VEINS) else {
                return;
            };
            (
                pending.to_vec(),
                data.get_long_array(Self::TICKED_VEINS)
                    .unwrap_or_default()
                    .as_chunks::<2>()
                    .0
                    .to_vec(),
            )
        };
        let previous_ticks = ticked.len();
        let mut completed = 0;
        for &packed in &pending {
            let pos = BlockPos::from_i64(packed);
            if pos.chunk_position() == ChunkPos::new(chunk.x, chunk.z)
                && self.is_in_build_limit(pos)
                && !self.finish_wet_vein(chunk, pos, &mut ticked, &tick_water)
            {
                // Later fluid ticks can change the faces this entry still needs to check.
                break;
            }
            ticked.retain(|&[mark, _]| mark != packed);
            completed += 1;
        }
        if completed != 0 || previous_ticks != ticked.len() {
            pending.drain(..completed);
            let mut data = data();
            for (key, positions) in [
                (VeinRules::PENDING_VEINS, pending),
                (Self::TICKED_VEINS, ticked.into_flattened()),
            ] {
                if positions.is_empty() {
                    data.child_tags.remove(key);
                } else {
                    data.put(key, NbtTag::LongArray(positions));
                }
            }
            chunk.mark_dirty(true);
        }
    }

    // Pairs of position and original face mask when a nested break left water.
    // Zero means no residual water to remove. Never persist registry ordinals.
    const TICKED_VEINS: &str = "pumpkin:sculk_vein_fluid_ticked";

    fn tick_vein_water(
        self: &Arc<Self>,
        pos: BlockPos,
        initial: BlockStateId,
        region: &[(ChunkPos, Arc<ChunkData>)],
        ticked: &mut Vec<[i64; 2]>,
        tick_water: &impl Fn(BlockPos),
    ) -> Option<i64> {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
        if let Some(&[_, faces]) = ticked.iter().find(|mark| mark[0] == pos.as_long()) {
            return Some(faces);
        }
        // An outlet can be in a different chunk. Keep the loaded fluid search
        // area published until the callback has written its chosen outlets.
        let mut neighbors = Vec::new();
        for (key, chunk) in region {
            if *key != pos.chunk_position() {
                neighbors.push(self.level.reserve_vein_owner(chunk)?);
            }
        }
        tick_water(pos);
        let current = self.get_block_state_id_if_loaded(&pos);
        if current == Some(initial) {
            // Java ticks liquid blocks after their fluid. For sculk growth,
            // the neighbor shape pass schedules water without changing the block.
            if initial == Block::WATER.default_state.id {
                if let Some(handler) = self.block_registry.get_pumpkin_block(Block::WATER.id) {
                    handler.on_scheduled_tick(OnScheduledTickArgs {
                        world: self,
                        block: &Block::WATER,
                        state_id: initial,
                        position: &pos,
                    });
                }
            } else if initial.to_block_id() != Block::SCULK_VEIN.id {
                self.update_from_neighbor_shapes(initial, &pos);
            }
        }
        drop(neighbors);
        let faces = if initial.to_block_id() == Block::SCULK_VEIN.id
            && current == Some(Block::WATER.default_state.id)
        {
            BlockDirection::all()
                .into_iter()
                .filter(|&face| VeinRules::has_face(initial, face))
                .fold(0i64, |mask, face| mask | (1 << face.to_index()))
        } else {
            0
        };
        ticked.push([pos.as_long(), faces]);
        Some(faces)
    }

    fn loaded_vein_region(
        &self,
        owner: &Arc<ChunkData>,
        pos: BlockPos,
    ) -> Option<Vec<(ChunkPos, Arc<ChunkData>)>> {
        // The fluid search reaches slope_find_distance + 1. Include the
        // neighbors of its outlets for nested shape updates.
        let reach = i32::from(
            Fluid::WATER
                .flow_in(self.dimension.fast_lava)
                .slope_find_distance,
        ) + 2;
        let mut region = Vec::with_capacity(4);
        for x in (pos.0.x - reach) >> 4..=(pos.0.x + reach) >> 4 {
            for z in (pos.0.z - reach) >> 4..=(pos.0.z + reach) >> 4 {
                let key = ChunkPos::new(x, z);
                let chunk = self.level.read_chunk_sync(&key, Arc::clone)?;
                if key == pos.chunk_position() && !Arc::ptr_eq(&chunk, owner) {
                    return None;
                }
                region.push((key, chunk));
            }
        }
        Some(region)
    }

    fn finish_wet_vein(
        self: &Arc<Self>,
        owner: &Arc<ChunkData>,
        pos: BlockPos,
        ticked: &mut Vec<[i64; 2]>,
        tick_water: &impl Fn(BlockPos),
    ) -> bool {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        let Some(initial) = self.get_block_state_id_if_loaded(&pos) else {
            return false;
        };
        let source = Block::WATER.default_state.id;
        let wet = |state: BlockStateId| {
            state.to_block_id() == Block::SCULK_VEIN.id && state.is_waterlogged()
        };
        if !VeinRules::needs_water_tick(initial) {
            return true;
        }
        let Some(region) = self.loaded_vein_region(owner, pos) else {
            return false;
        };
        let still_loaded = || {
            region.iter().all(|(key, chunk)| {
                self.level
                    .read_chunk_sync(key, |current| Arc::ptr_eq(chunk, current))
                    == Some(true)
            })
        };
        let Some(residual) = self.tick_vein_water(pos, initial, &region, ticked, tick_water) else {
            self.generation_retries.push(pos.chunk_position());
            return false;
        };
        if !still_loaded() {
            return false;
        }
        let Some(current) = self.get_block_state_id_if_loaded(&pos) else {
            return false;
        };
        // Nested flow can already have removed a subset of the original
        // faces. Never restore one, or replace a new block placed by a callback.
        let supported = |face: BlockDirection| {
            let support = pos.offset(face.to_offset());
            self.get_block_state_id_if_loaded(&support)
                .is_some_and(|id| VeinRules::supports_face(id.to_state(), face))
        };
        let updated = if current == source && residual != 0 {
            if BlockDirection::all()
                .into_iter()
                .any(|face| residual & (1 << face.to_index()) != 0 && supported(face))
            {
                return still_loaded();
            }
            BlockStateId::AIR
        } else if wet(current)
            && wet(initial)
            && BlockDirection::all().into_iter().all(|face| {
                !VeinRules::has_face(current, face) || VeinRules::has_face(initial, face)
            })
        {
            VeinRules::supported_state(current, supported)
        } else {
            return true;
        };
        if !still_loaded() {
            return false;
        }
        // This chunk may already be visible outside simulation distance.
        if updated != current
            && self
                .set_block_state_if(
                    &pos,
                    updated,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::UPDATE_KNOWN_SHAPE,
                    |observed| observed == current,
                )
                .is_none()
        {
            self.generation_retries.push(pos.chunk_position());
            return false;
        }
        if !still_loaded() {
            return false;
        }
        if updated != BlockStateId::AIR && self.get_block_state_id_if_loaded(&pos) == Some(updated)
        {
            let flow = Fluid::WATER.flow_in(self.dimension.fast_lava);
            self.schedule_fluid_tick(&Fluid::WATER, pos, flow.tick_delay, TickPriority::Normal);
        }
        true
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
            // Preserve the published set while its membership is unchanged.
            // The region tick plan shares it across ticks.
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
        let spawnable_chunks = self.count_natural_spawn_chunks(
            players
                .iter()
                .filter(|player| spectators_generate_chunks || !player.is_spectator())
                .map(|player| player.get_entity().chunk_pos.load()),
        );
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
            if self
                .level
                .spawn_task(async move {
                    // TODO: a refused chunk is read and logged again every tick, see
                    // `request_entity_chunk`.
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
                })
                .is_none()
            {
                self.pending_forced_entity_chunks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&pos);
            }
        }

        self.refresh_spawn_state(|| SpawnState::new(spawnable_chunks, &self.entities, self));
    }

    fn refresh_spawn_state(&self, count: impl Fn() -> SpawnState) {
        // Only repeat the scan under the registration lock if the roster changed.
        let entities = self.entities.load_full();
        let mut state = Arc::new(count());
        let registration = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !Arc::ptr_eq(&entities, &self.entities.load()) {
            state = Arc::new(count());
        }
        let previous = self.spawn_state.swap(state);
        drop(registration);
        drop(previous);
    }

    fn take_poi_chunks(
        &self,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Vec<(ChunkPos, Arc<ChunkData>)> {
        let mut chunks = Vec::new();
        // Retry each postponed scan at most once. Weak references let the
        // chunk unload while its region is busy.
        let retries =
            (0..self.pending_poi_scans.len()).filter_map(|_| self.pending_poi_scans.pop());
        for (pos, chunk) in retries
            .take(poi_scan::MAX_CHUNKS_PER_TICK)
            .chain(self.poi_chunk_receiver.try_iter())
            .take(poi_scan::MAX_CHUNKS_PER_TICK * 2)
        {
            if deferred.contains_chunk(pos) {
                self.pending_poi_scans.push((pos, chunk));
            } else if let Some(chunk) = chunk.upgrade() {
                chunks.push((pos, chunk));
                if chunks.len() == poi_scan::MAX_CHUNKS_PER_TICK {
                    break;
                }
            }
        }
        chunks
    }

    fn scan_poi_chunks(&self, chunks: Vec<(ChunkPos, Arc<ChunkData>)>) {
        let mut storage = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, chunk) in chunks {
            if let Some(current) = self.level.loaded_chunks.get(&pos)
                && Arc::ptr_eq(current.value(), &chunk)
            {
                poi_scan::scan_chunk(&mut storage, &chunk);
            }
        }
    }

    fn count_natural_spawn_chunks(&self, player_chunks: impl Iterator<Item = Vector2<i32>>) -> i32 {
        self.natural_spawn_chunk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count(player_chunks.collect())
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        // The tick holding this lock may be waiting for the calling handler.
        pumpkin_world::region::RegionDirectory::check_can_drain().map_err(|err| err.to_string())?;
        let drain = self
            .regional_ticks
            .lock()
            .await
            .close()
            .await
            .map_err(|error| format!("Regional tick failed during shutdown: {error}"));
        *self.transfers_open.write().await = false;
        let save = self.save_for_shutdown().await;
        let close = self.close_storage().await;
        [drain, close, save]
            .into_iter()
            .filter_map(Result::err)
            .reduce(|first, next| format!("{first}. {next}"))
            .map_or(Ok(()), Err)
    }

    pub(crate) async fn save_for_unload(&self) -> Result<(), String> {
        // Hold off the next tick while saving. A failed or cancelled unload
        // leaves the world on the server, so it must still be able to tick.
        let mut ticks = self
            .regional_ticks
            .try_lock()
            .map_err(|_| "Cannot unload a world during its tick")?;
        if ticks.closed {
            return Err("World is already unloading".to_owned());
        }
        ticks.reap(true).await.map_err(|err| err.to_string())?;
        self.save_for_shutdown().await?;
        self.server
            .upgrade()
            .ok_or("Server stopped")?
            .player_data_storage
            .finish_vehicle_dimension(self)
            .await
            .map_err(|error| format!("Cannot close vehicle storage: {error}"))?;
        ticks.closed = true;
        Ok(())
    }

    pub(crate) fn claim_pending_drop(&self, pos: Vector3<f64>) -> CargoClaim {
        self.claim_vehicle_cargo([CargoScope::PendingDrop(
            BlockPos::floored(pos.x, pos.y, pos.z).chunk_position(),
        )])
    }

    pub(crate) fn claim_vehicle_drop(&self, pos: Vector2<i32>) -> CargoClaim {
        self.claim_vehicle_cargo([CargoScope::Drop(pos)])
    }

    pub(crate) fn claim_hopper_transfer(
        &self,
        chunks: impl IntoIterator<Item = Vector2<i32>>,
    ) -> CargoClaim {
        self.claim_vehicle_cargo(chunks.into_iter().map(CargoScope::Hopper))
    }

    fn claim_vehicle_cargo(&self, chunks: impl IntoIterator<Item = CargoScope>) -> CargoClaim {
        let chunks: Vec<_> = chunks.into_iter().collect();
        let mut activity = self
            .cargo_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in &chunks {
            *activity.active.entry(*pos).or_default() += 1;
            if let Some(capturing) = &mut activity.capturing {
                capturing.insert(*pos);
            }
        }
        CargoClaim {
            activity: self.cargo_activity.clone(),
            chunks,
        }
    }

    fn begin_cargo_capture(&self) {
        self.begin_cargo_capture_if(|_| true);
    }

    fn begin_cargo_capture_if(&self, include: impl Fn(&CargoScope) -> bool) {
        let mut activity = self
            .cargo_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        activity.capturing = Some(activity.active.keys().copied().filter(include).collect());
    }

    fn finish_cargo_capture(&self) -> FxHashSet<CargoScope> {
        self.cargo_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capturing
            .take()
            .unwrap_or_default()
    }

    pub(crate) fn flush_vehicle_drops(&self) {
        // Process each batch once. A failed publication must neither spin
        // nor hold up another vehicle's drops.
        let mut pending = Vec::new();
        while let Some(drops) = self.pending_vehicle_drops.pop() {
            if self.server.upgrade().is_some_and(|server| {
                !server
                    .player_data_storage
                    .retire_destroyed_cargo(&server, drops.vehicle)
            }) {
                pending.push(drops);
            } else {
                drops.scatter();
            }
        }
        for drops in pending {
            self.pending_vehicle_drops.push(drops);
        }
    }

    pub(crate) async fn save_for_shutdown(&self) -> Result<(), String> {
        self.flush_vehicle_drops();
        self.save_forced_chunks().await;
        // A disabled fight has no state to flush. Preserve its unreadable file on unload.
        self.write_dimension_data(true).await
    }

    pub(crate) async fn close_storage(&self) -> Result<(), String> {
        let chunks: Vec<Vector2<i32>> = self
            .block_entities
            .iter()
            .map(|chunk_block_entities| *chunk_block_entities.key())
            .collect();
        for chunk_pos in chunks {
            self.save_block_entities(chunk_pos);
        }

        // Save block POIs to disk.
        let save_result = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save_all();
        if let Err(e) = save_result {
            error!("Failed to save POI: {e}");
        }

        self.level.close_storage().await
    }

    /// Vanilla `ServerLevel.isAllowedToEnterPortal`.
    pub(crate) fn is_allowed_to_enter_portal(&self, to: &Self) -> bool {
        to.dimension != Dimension::THE_NETHER
            || self
                .level_info
                .load()
                .game_rules
                .allow_entering_nether_using_portals
    }

    // Java's radius 3 portal ticket keeps the central 3x3 entity-ticking for 300 ticks.
    const PORTAL_TICKET_TIMEOUT: i64 = 300;
    const PORTAL_TICKET_LEVEL: i8 =
        pumpkin_world::chunk_system::ChunkLoading::get_level_from_simulation_distance(1);

    pub(crate) fn place_portal_ticket(&self, pos: BlockPos) {
        let center = pos.chunk_position();
        let expires = self
            .get_world_age()
            .saturating_add(Self::PORTAL_TICKET_TIMEOUT);
        let mut tickets = self
            .portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tickets.insert(center, expires).is_none() {
            let mut loading = self
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loading.add_ticket(center, Self::PORTAL_TICKET_LEVEL);
            loading.send_change();
        }
    }

    fn portal_chunks(center: Vector2<i32>) -> impl Iterator<Item = Vector2<i32>> {
        pumpkin_data::chunk_view_lut::get_chebyshev_square(1)
            .iter()
            .map(move |&(x, z)| center.add_raw(i32::from(x), i32::from(z)))
    }

    pub(crate) fn has_portal_ticket(&self, pos: Vector2<i32>) -> bool {
        let now = self.get_world_age();
        let tickets = self
            .portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::portal_chunks(pos)
            .any(|center| tickets.get(&center).is_some_and(|expires| *expires > now))
    }

    fn collect_portal_chunks(&self, active: &mut FxHashSet<Vector2<i32>>) {
        let now = self.get_world_age();
        self.portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|center, expires| {
                if now >= *expires {
                    let mut loading = self
                        .level
                        .chunk_loading
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    loading.remove_ticket(*center, Self::PORTAL_TICKET_LEVEL);
                    loading.send_change();
                    return false;
                }
                active.extend(Self::portal_chunks(*center));
                true
            });
    }

    // ASYNC: Load the exit in the portal lookup task, before the world tick waits on its owners.
    pub(crate) async fn queue_portal_teleport(
        &self,
        entity_id: i32,
        revision: u64,
        cause: TeleportCause,
        transition: portal::PortalDestination,
    ) {
        let Some(entity) = self.get_entity_by_id(entity_id) else {
            return;
        };
        let source = TransferPin::new(&entity);
        let ticket = match &transition {
            portal::PortalDestination::Ready(exit)
            | portal::PortalDestination::Retry {
                transition: exit, ..
            } => {
                let chunk = BlockPos::floored_v(exit.position).chunk_position();
                let Some(ticket) = exit.new_world.level.retain_chunk(chunk).await else {
                    return;
                };
                if exit.new_world.regions().is_closed() {
                    return;
                }
                Some(ticket)
            }
            portal::PortalDestination::Gateway(..) => None,
        };
        if self.regions().is_closed() {
            return;
        }
        self.pending_portal_teleports.push(PendingPortalTeleport {
            _source: source,
            revision,
            destination: ticket.map(Arc::new),
            entity_id,
            cause,
            transition,
        });
    }

    pub(crate) fn retry_portal_teleport(
        &self,
        entity_id: i32,
        revision: u64,
        cause: TeleportCause,
        transition: portal::PortalDestination,
        destination: Option<Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        if let Some(entity) = self.get_entity_by_id(entity_id)
            && entity.get_entity().teleport_revision() == revision
        {
            self.pending_portal_teleports.push(PendingPortalTeleport {
                _source: TransferPin::new(&entity),
                revision,
                destination,
                entity_id,
                cause,
                transition,
            });
        }
    }

    pub(crate) fn queue_pending_mount(
        &self,
        seat: crate::entity::TransferredSeat,
        player: &Arc<Player>,
        teleport_id: i32,
        revision: crate::entity::PassengerRevision,
        cause: TeleportCause,
    ) {
        self.pending_mounts.push(PendingMount {
            cause,
            seat,
            player: Arc::downgrade(player),
            teleport_id,
            revision,
        });
    }

    fn complete_gateway(
        self: &Arc<Self>,
        target: &Arc<dyn EntityBase>,
        revision: u64,
        request: &Arc<()>,
        exit: Option<crate::block::entities::end_gateway::GatewayExit>,
    ) {
        let entity = target.get_entity();
        if !Arc::ptr_eq(&entity.world.load(), self) {
            return;
        }
        // Release a suspended pearl even when lookup failed or a newer teleport won.
        let accepted = entity
            .portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|portal| {
                portal
                    .gateway_request
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, request))
            });
        if accepted.is_none() || entity.teleport_revision() != revision || !target.can_use_portal()
        {
            return;
        }
        let Some(position) = exit.and_then(|prepared| prepared.resolve(self)) else {
            return;
        };
        let angle = (entity.entity_type == &EntityType::ENDER_PEARL).then_some(0.0);
        Entity::complete_portal_teleport(
            self,
            target,
            TeleportCause::EndGateway,
            portal::TeleportTransition::absolute(self.clone(), position, angle, angle),
            None,
        );
    }

    async fn prepare_portal_destination(
        destination: &mut Option<Arc<pumpkin_world::level::FetchTicket>>,
        transition: &portal::TeleportTransition,
        role: Option<&mut crate::entity::TransferRole>,
    ) -> Option<(BlockPos, Vec<Arc<dyn EntityBase>>)> {
        let world = &transition.new_world;
        if world.regions().is_closed() {
            return None;
        }
        let position = BlockPos::floored_v(transition.position);
        let chunk = position.chunk_position();
        if destination
            .as_ref()
            .is_none_or(|ticket| !ticket.retains(&world.level, chunk))
        {
            *destination = Some(Arc::new(world.level.retain_chunk(chunk).await?));
        }
        // A redirected passenger can reattach in a different region.
        let mut extra = Vec::new();
        if let Some(crate::entity::TransferRole::Passenger(seat)) = role {
            if let Some(vehicle) = seat.as_ref().and_then(|seat| seat.vehicle(world)) {
                extra.push(vehicle);
            } else {
                // No vehicle owner will be acquired. Keep the approved move on foot.
                *seat = None;
            }
        }
        Some((position, extra))
    }

    fn finish_pending_teleport(
        world: &Arc<Self>,
        entity: &Arc<dyn EntityBase>,
        request: u64,
        cause: TeleportCause,
        crossing: portal::TeleportTransition,
        retry: Option<(u64, u64, portal::RetryStage)>,
        destination: Option<Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        let base = entity.get_entity();
        if base.teleport_revision() != request {
            return;
        }
        if let Some((revision, epoch, stage)) = retry {
            let current = match &stage {
                portal::RetryStage::Command(_) => base.command_transfer_current(revision, epoch),
                _ => base.transfer_current(revision, epoch),
            };
            if !current {
                return;
            }
            match stage {
                portal::RetryStage::AwaitAdmission => {}
                portal::RetryStage::Command(passengers) => {
                    if let Some(moved) = base.resume_direct_transfer(
                        world,
                        &crossing,
                        cause,
                        request,
                        passengers.as_ref(),
                        destination.as_ref(),
                    ) {
                        entity.on_teleported(&crossing.new_world, moved);
                    }
                    return;
                }
                portal::RetryStage::Cargo { role, passengers } => {
                    return Entity::finish_cargo_portal(
                        world,
                        entity,
                        cause,
                        &crossing,
                        request,
                        revision,
                        epoch,
                        &role,
                        &passengers,
                        destination.as_ref(),
                    );
                }
            }
        }
        Entity::complete_portal_teleport(world, entity, cause, crossing, destination);
    }

    async fn drain_pending_portal_teleports(
        self: &Arc<Self>,
    ) -> Result<(), region::RegionAccessError> {
        self.drain_pending_transfers(None).await
    }

    pub(crate) async fn drain_command_transfers(
        self: &Arc<Self>,
    ) -> Result<(), region::RegionAccessError> {
        self.drain_pending_transfers(Some(TeleportCause::Command))
            .await
    }

    // ASYNC: A crossing may need regions in both worlds before it can move the riders.
    async fn drain_pending_transfers(
        self: &Arc<Self>,
        only: Option<TeleportCause>,
    ) -> Result<(), region::RegionAccessError> {
        // A region can disappear between planning and dispatch. Leave retries
        // for the next drain so one missing destination cannot stall the tick.
        for _ in 0..self.pending_portal_teleports.len() {
            let Some(mut pending) = self.pending_portal_teleports.pop() else {
                break;
            };
            if only.is_some_and(|cause| pending.cause != cause) {
                self.pending_portal_teleports.push(pending);
                continue;
            }
            let Some(entity) = self.get_entity_by_id(pending.entity_id) else {
                continue;
            };
            let (transition, mut retry) = match pending.transition {
                portal::PortalDestination::Ready(ref transition) => (transition, None),
                portal::PortalDestination::Retry {
                    ref transition,
                    ref stage,
                    revision,
                    epoch,
                } => (transition, Some((revision, epoch, stage.clone()))),
                portal::PortalDestination::Gateway(request, exit) => {
                    // Resolving an exit can build an island before the landing region is known.
                    self.run_shared_gameplay(move |world| {
                        world.complete_gateway(&entity, pending.revision, &request, exit);
                    })
                    .await?;
                    continue;
                }
            };
            if entity.get_entity().teleport_revision() != pending.revision {
                continue;
            }
            let role = match &mut retry {
                Some((_, _, portal::RetryStage::Cargo { role, .. })) => Some(role),
                _ => None,
            };
            let Some((position, extra)) =
                Self::prepare_portal_destination(&mut pending.destination, transition, role).await
            else {
                continue;
            };
            let crossing = transition.clone();
            let destination = pending.destination.clone();
            let result = self
                .run_entity_transition(
                    entity,
                    transition.new_world.clone(),
                    position,
                    extra,
                    move |world, entity| {
                        Self::finish_pending_teleport(
                            world,
                            entity,
                            pending.revision,
                            pending.cause,
                            crossing,
                            retry,
                            destination,
                        );
                    },
                )
                .await;
            if let Err(error) = result {
                if !error.is_owner_unavailable() {
                    return Err(error);
                }
                if !self.regions().is_closed() && !transition.new_world.regions().is_closed() {
                    self.pending_portal_teleports.push(pending);
                }
            }
        }
        self.drain_pending_mounts(only).await
    }

    async fn drain_pending_mounts(
        self: &Arc<Self>,
        only: Option<TeleportCause>,
    ) -> Result<(), region::RegionAccessError> {
        for _ in 0..self.pending_mounts.len() {
            let Some(pending) = self.pending_mounts.pop() else {
                break;
            };
            if only.is_some_and(|cause| pending.cause != cause) {
                self.pending_mounts.push(pending);
                continue;
            }
            let Some(vehicle) = pending.seat.vehicle(self) else {
                continue;
            };
            let Some(player) = pending.player.upgrade() else {
                continue;
            };
            // A newer request may be waiting for a different region without
            // having published a position yet. Do not wait on its source owner.
            if player.get_entity().passenger_revision() != pending.revision {
                continue;
            }
            let seat = pending.seat.clone();
            let position = vehicle.get_entity().block_pos.load();
            let result = self
                .run_entity_transition(
                    vehicle,
                    self.clone(),
                    position,
                    vec![player.clone()],
                    move |world, vehicle| {
                        if !world
                            .get_player_by_uuid(player.gameprofile.id)
                            .is_some_and(|registered| Arc::ptr_eq(&registered, &player))
                            || vehicle.get_entity().is_removed()
                            || player.get_entity().is_removed()
                            || player.get_entity().has_vehicle()
                            || !Arc::ptr_eq(&player.get_entity().world.load(), world)
                        {
                            return;
                        }
                        vehicle.get_entity().mount_transferred_player(
                            vehicle.clone(),
                            &player,
                            pending.teleport_id,
                            pending.revision,
                            &seat,
                        );
                    },
                )
                .await;
            if let Err(error) = result {
                if !error.is_owner_unavailable() {
                    return Err(error);
                }
                if !self.regions().is_closed() {
                    self.pending_mounts.push(pending);
                }
            }
        }
        Ok(())
    }

    /// A live chunk replaces all its records together. If any passenger's cargo
    /// is busy, leave the chunk untouched for the next save or unload sweep.
    fn capture_entity_chunks(
        &self,
        entities: &[Arc<dyn EntityBase>],
        live: &FxHashSet<Vector2<i32>>,
        selected: Option<&FxHashSet<Vector2<i32>>>,
        unloading: bool,
    ) -> (EntitySnapshots, FxHashSet<Vector2<i32>>) {
        self.capture_entity_chunks_with_owners(
            entities,
            live,
            selected,
            unloading,
            &mut FxHashMap::default(),
        )
    }

    fn capture_entity_chunks_with_owners(
        &self,
        entities: &[Arc<dyn EntityBase>],
        live: &FxHashSet<Vector2<i32>>,
        selected: Option<&FxHashSet<Vector2<i32>>>,
        unloading: bool,
        player_owned: &mut FxHashMap<Uuid, ChunkPos>,
    ) -> (EntitySnapshots, FxHashSet<Vector2<i32>>) {
        // Skip sources already claimed at the start of this pass. Later claims
        // invalidate the affected records before publication.
        let mut incomplete: FxHashSet<_> = self
            .cargo_activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capturing
            .iter()
            .flatten()
            .copied()
            .map(CargoScope::pos)
            .collect();
        let mut groups = EntitySnapshots::default();
        for pos in live {
            groups.entry(*pos).or_default();
        }
        let roots = {
            let _guard = self
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entities
                .iter()
                .filter_map(|entity| {
                    let base = entity.get_entity();
                    let pos = base.chunk_pos.load();
                    if selected.is_some_and(|chunks| !chunks.contains(&pos))
                        || base.is_removed()
                        || is_saved_as_passenger(entity.as_ref())
                    {
                        return None;
                    }
                    let tree = PassengerTree::capture(entity.clone());
                    if !unloading && tree.saved_by_player() {
                        tree.visit_uuids(&mut |id| {
                            player_owned.insert(id, pos);
                        });
                        return None;
                    }
                    Some((pos, tree, incomplete.contains(&pos)))
                })
                .collect::<Vec<_>>()
        };
        // Preserve the selected positions even if a callback moves the root
        // again during serialization. Busy roots also link their old chunks.
        let mut captured = Vec::with_capacity(roots.len());
        for (pos, root, already_busy) in roots {
            root.visit_uuids(&mut |id| captured.push((id, pos)));
            if already_busy {
                groups.entry(pos).or_default();
                continue;
            }
            let record = root.serialize();
            // The root can move between reading its chunk and writing Pos.
            // Never replace either chunk with half of a crossing.
            if let Some(recorded) = serialized_chunk(&record)
                && recorded != pos
            {
                groups.entry(pos).or_default();
                incomplete.insert(pos);
                incomplete.insert(recorded);
                continue;
            }
            if root.matches(&record) {
                groups.entry(pos).or_default().push((root, record));
            } else {
                groups.entry(pos).or_default();
                incomplete.insert(pos);
            }
        }
        incomplete.retain(|pos| groups.contains_key(pos));
        for scope in self.finish_cargo_capture() {
            let pos = scope.pos();
            if groups.contains_key(&pos)
                || (matches!(scope, CargoScope::Drop(_) | CargoScope::PendingDrop(_))
                    && selected.is_none_or(|chunks| chunks.contains(&pos)))
            {
                incomplete.insert(pos);
            }
        }
        if let Some(server) = self.server.upgrade() {
            server
                .player_data_storage
                .extend_busy_chunks(self, &captured, &mut incomplete);
        }
        groups.retain(|pos, _| !incomplete.contains(pos));
        (groups, incomplete)
    }

    async fn prepare_entity_destinations<'a>(
        &'a self,
        groups: &mut EntitySnapshots,
        busy: &mut FxHashSet<Vector2<i32>>,
    ) -> PreparedEntities<'a> {
        let mut captured = FxHashMap::default();
        let mut positions = Vec::new();
        for (&pos, trees) in groups.iter() {
            if !trees.is_empty() {
                positions.push(pos);
            }
            for (tree, _) in trees {
                tree.visit_uuids(&mut |id| {
                    captured.insert(id, pos);
                });
            }
        }
        let unreadable = if let Some(server) = self.server.upgrade() {
            server
                .player_data_storage
                .unreadable_transfers(self, |pos| groups.contains_key(&pos), &captured)
                .await
        } else {
            FxHashSet::default()
        };
        let mut refused = FxHashSet::default();
        let destinations = self
            .level
            .prepare_entity_chunks(positions, &mut refused)
            .await;
        let mut preserved = FxHashMap::default();
        if let Some(server) = self.server.upgrade() {
            server
                .player_data_storage
                .protect_world_sources(self, &captured, &mut refused);
            // If a source cannot be read, it too loses its incoming replacements.
            // Recompute until every remaining source can be carried forward.
            loop {
                preserved = server.player_data_storage.transfer_sources(
                    self,
                    |pos| groups.contains_key(&pos) && !refused.contains(&pos),
                    unreadable.iter().copied().chain(
                        captured
                            .iter()
                            .filter_map(|(&id, pos)| refused.contains(pos).then_some(id)),
                    ),
                );
                let previous = refused.len();
                Self::preserve_transfer_sources(&destinations, &preserved, &mut refused).await;
                if previous == refused.len() {
                    break;
                }
            }
        }
        groups.retain(|pos, _| !refused.contains(pos));
        busy.extend(refused);
        PreparedEntities {
            destinations,
            preserved,
        }
    }

    async fn preserve_transfer_sources(
        destinations: &pumpkin_world::level::EntityChunkDestinations<'_>,
        sources: &crate::data::player_server::VehicleSnapshot,
        refused: &mut FxHashSet<Vector2<i32>>,
    ) {
        // Keep only the affected records, not an entire connected component of
        // otherwise healthy chunks. The regular transfer filter handles retries.
        for (&pos, ids) in sources {
            let Some(chunk) = destinations.chunk(&pos) else {
                continue;
            };
            if !chunk.live.load(Ordering::Acquire) {
                continue;
            }
            let mut cached = Vec::new();
            for tree in chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
            {
                crate::data::player_server::vehicle_ids(tree, &mut cached);
            }
            let ids: FxHashSet<_> = ids
                .iter()
                .copied()
                .filter(|id| !cached.contains(id))
                .collect();
            if ids.is_empty() {
                continue;
            }
            let stored = match destinations.stored_chunk(pos).await {
                Ok(Some(stored)) => stored,
                Ok(None) => continue,
                Err(_) => {
                    refused.insert(pos);
                    continue;
                }
            };
            let mut records = stored
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            records.retain(|tree| tree.get_uuid("UUID").is_some());
            crate::data::player_server::filter_vehicle_records(&mut records, |id| {
                ids.contains(&id)
            });
            chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .append(&mut records);
        }
    }

    fn save_entities_by_chunk(
        &self,
        destinations: PreparedEntities<'_>,
        groups: EntitySnapshots,
        live_chunks: &FxHashSet<Vector2<i32>>,
        unloading: bool,
    ) -> crate::data::player_server::VehicleSnapshot {
        self.store_snapshot_records(
            destinations,
            snapshot_records(groups),
            live_chunks,
            unloading,
            &FxHashSet::default(),
        )
    }

    fn store_snapshot_records(
        &self,
        destinations: PreparedEntities<'_>,
        records: FxHashMap<ChunkPos, Vec<NbtCompound>>,
        live_chunks: &FxHashSet<ChunkPos>,
        unloading: bool,
        refused: &FxHashSet<ChunkPos>,
    ) -> crate::data::player_server::VehicleSnapshot {
        let PreparedEntities {
            destinations,
            preserved,
        } = destinations;
        for (pos, mut records) in records {
            if refused.contains(&pos) {
                continue;
            }
            let Some(chunk) = destinations.chunk(&pos) else {
                debug_assert!(records.is_empty());
                continue;
            };
            let mut data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let live = chunk.live.load(Relaxed);
            if !live && records.is_empty() {
                continue;
            }
            // Activation during the snapshot can publish entities absent from this list.
            if let Some(server) = self.server.upgrade() {
                server
                    .player_data_storage
                    .record_chunk(self, pos, &records, unloading);
                if live && live_chunks.contains(&pos) && !data.is_empty() {
                    // Carry an unconfirmed transfer forward without marking its
                    // old chunk as the new dormant location.
                    let mut fresh = Vec::new();
                    for record in &records {
                        crate::data::player_server::vehicle_ids(record, &mut fresh);
                    }
                    data.retain(|record| record.get_uuid("UUID").is_some());
                    crate::data::player_server::filter_vehicle_records(&mut data, |id| {
                        server.player_data_storage.pending_transfer(
                            self,
                            id,
                            pos,
                            preserved.get(&pos).is_some_and(|ids| ids.contains(&id)),
                        ) && !fresh.contains(&id)
                    });
                    records.append(&mut data);
                }
            }
            merge_entity_records(&mut data, live && live_chunks.contains(&pos), records);
            if let Some(server) = self.server.upgrade() {
                server
                    .player_data_storage
                    .carry_handbacks(self, pos, &mut data);
            }
            chunk.mark_dirty(true);
            if unloading {
                // The records are now authoritative, even while the chunk stays cached for I/O.
                chunk.live.store(false, Ordering::Release);
                self.level.queue_entity_tick_update(pos);
            }
        }
        // Synchronization takes the same lock after the snapshot is installed.
        drop(destinations);
        preserved
    }

    pub fn attach_level_hooks(self: &Arc<Self>) {
        let hook = Arc::downgrade(self) as Weak<dyn ChunkSaveHook>;
        self.level.chunk_save_hook.store(Arc::new(Some(hook)));
    }

    fn serialize_block_entity_nbt(&self, block_entity: &dyn BlockEntity) -> NbtCompound {
        // Clear dirty before reading live state so a concurrent mutation isn't lost.
        block_entity.clear_dirty();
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
        loop {
            let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
            let mut serialized: Vec<_> = block_entities
                .iter()
                .map(|entity| {
                    let entity = entity.as_ref();
                    (
                        entity.get_position(),
                        entity,
                        self.serialize_block_entity_nbt(entity),
                    )
                })
                .collect();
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
            serialized.retain(|(pos, entity, _)| {
                live.get(pos)
                    .is_some_and(|current| std::ptr::addr_eq(current.as_ref(), *entity))
            });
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
        };
        if needs_sync {
            self.write_block_entities_to_chunk(chunk, &block_entities);
        }
        if remove_from_world {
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
            self.block_entities
                .remove_if(&chunk_pos, |_, entities| entities.is_empty());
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

    /// Returns whether this region is processing the level tick, including block events.
    #[must_use]
    pub fn is_handling_tick(&self) -> bool {
        tick::ChunkTickScope::is_active(self)
    }

    pub fn add_synced_block_event(&self, pos: BlockPos, block: &Block, r#type: u8, data: u8) {
        self.synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(BlockEvent {
                pos,
                block: block.id,
                r#type,
                data,
            });
    }

    /// Runs pending events when the caller already has access to the whole world.
    pub fn flush_synced_block_events(self: &Arc<Self>) {
        let active = self.ticking_chunks(&pumpkin_world::region::DeferredRegions::default());
        let waiting = FxHashSet::default();
        loop {
            let events = self.ready_block_events(&active, &waiting);
            if events.is_empty() {
                break;
            }
            self.apply_block_events(events);
        }
    }

    fn ready_block_events(
        &self,
        active: &TickingChunks,
        waiting: &FxHashSet<BlockEvent>,
    ) -> Vec<BlockEvent> {
        let mut events: Vec<_> = self
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .filter(|event| {
                let chunk = event.pos.chunk_position();
                active.includes(chunk)
                    && active.area.in_block_ticking_range(chunk)
                    && !waiting.contains(event)
            })
            .collect();
        events.retain(|event| self.level.is_chunk_loaded(&event.pos.chunk_position()));
        events
    }

    fn apply_block_events(self: &Arc<Self>, events: Vec<BlockEvent>) {
        let _scope = tick::ChunkTickScope::enter(self, FxHashSet::default());
        for event in events {
            let chunk_pos = event.pos.chunk_position();
            // Leave each event in the set until its turn. An earlier handler can
            // cancel it or queue a duplicate, and can enqueue itself again.
            if !self.level.is_chunk_loaded(&chunk_pos)
                || !self
                    .synced_block_event_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&event)
            {
                continue;
            }
            // A busy region may have missed the pre-event flush. Only take the
            // change for this event now that we own its chunk.
            let pending = self
                .unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&event.pos);
            if let Some(state) = pending {
                self.send_block_updates([(event.pos, state)]);
            }
            let block = self.get_block(&event.pos);
            if block.id != event.block
                || !self.block_registry.on_synced_block_event(
                    block,
                    self,
                    &event.pos,
                    event.r#type,
                    event.data,
                )
            {
                continue;
            }
            // Vanilla sends it to players within 64 blocks of the block corner, not to every
            // chunk viewer.
            let origin = event.pos.0.to_f64();
            let players = self.players.load();
            Self::broadcast_editioned_to(
                &CBlockEvent::new(
                    event.pos,
                    event.r#type,
                    event.data,
                    VarInt(event.block.as_u16() as i32),
                ),
                &CBedrockBlockEvent {
                    block_position: event.pos,
                    event_type: event.r#type.into(),
                    event_value: event.data.into(),
                },
                players.iter().filter(|player| {
                    player
                        .get_entity()
                        .pos
                        .load()
                        .squared_distance_to_vec(&origin)
                        < BLOCK_EVENT_RANGE * BLOCK_EVENT_RANGE
                }),
            );
        }
    }

    pub(crate) fn capture_vehicle_rides(
        &self,
        players: &[Arc<Player>],
    ) -> Vec<Option<VehicleRideStart>> {
        players
            .iter()
            .map(|player| self.capture_vehicle_ride(player))
            .collect()
    }

    fn capture_vehicle_ride(&self, player: &Arc<Player>) -> Option<VehicleRideStart> {
        let client = player.client.java()?;
        let rider = player.get_entity();
        let vehicle = rider
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let carrier = vehicle.as_ref()?.upgrade()?;
        let carrier = carrier.get_entity();
        let statistic = carrier.riding_statistic()?;
        if !std::ptr::eq(player.world().as_ref(), self)
            || !std::ptr::eq(carrier.world.load().as_ref(), self)
        {
            return None;
        }
        let attachment = rider.riding_revision();
        let endpoint = client.watch_vehicle_ride_end(attachment);
        let position = rider.pos.load();
        drop(vehicle);
        Some(VehicleRideStart {
            player: player.clone(),
            position,
            endpoint,
            attachment,
            statistic,
        })
    }

    pub(crate) fn record_vehicle_rides(&self, rides: Vec<Option<VehicleRideStart>>) {
        for ride in rides.into_iter().flatten() {
            self.record_vehicle_ride(&ride);
        }
    }

    fn record_vehicle_ride(&self, ride: &VehicleRideStart) {
        let rider = ride.player.get_entity();
        let live_end = {
            let _vehicle = rider
                .vehicle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (std::ptr::eq(ride.player.world().as_ref(), self)
                && rider.riding_revision() == ride.attachment)
                .then(|| rider.pos.load())
        };
        let Some(end) = live_end
            .or_else(|| ride.endpoint.get().copied())
            .or_else(|| {
                ride.player
                    .client
                    .java()
                    .and_then(|client| client.last_vehicle_rider_position(ride.attachment))
            })
        else {
            return;
        };
        let distance = ((end - ride.position).length() as f32 * 100.0).round() as i32;
        if distance > 0 {
            ride.player.increment_custom_stat(ride.statistic, distance);
        }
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
                if active_chunks.contains(chunk) && self.level.is_chunk_loaded(&chunk) {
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

    fn send_block_updated(
        &self,
        position: &BlockPos,
        old_state: BlockStateId,
        new_state: BlockStateId,
    ) {
        self.register_block_change(*position, new_state);
        // Extracted collision lists are canonical VoxelShape.toAabbs() geometry.
        if old_state.to_state().collision_shapes == new_state.to_state().collision_shapes {
            return;
        }
        let ticking = {
            let active = self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.contains(&position.chunk_position())
        };
        if !ticking {
            return;
        }
        let sequence = self
            .navigation_change_sequence
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let entities = self.entities.load_full();
        for entity in entities.iter() {
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity()
                    .on_navigation_block_changed(*position, self.uuid, sequence);
            }
        }
    }

    pub fn register_block_change(&self, position: BlockPos, block_state_id: BlockStateId) {
        self.unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(position, block_state_id);
    }

    /// Queues block state changes for broadcast to nearby players.
    ///
    /// Call [`flush_block_updates`](Self::flush_block_updates) afterward to send the packets.
    pub fn queue_block_updates(&self, changes: &[(BlockPos, BlockStateId)]) {
        let mut guard = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, state_id) in changes {
            guard.insert(*pos, *state_id);
        }
    }

    /// Sends the queued block changes, one packet per chunk section.
    pub fn flush_block_updates(&self) {
        let mut changes = std::mem::take(
            &mut *self
                .block_change_buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        changes.extend(
            self.unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(),
        );
        let players = self.players.load();
        if !changes.is_empty() && !players.is_empty() {
            self.send_block_changes(&players, &mut changes);
        }
        changes.clear();
        *self
            .block_change_buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = changes;
    }

    fn send_block_updates(&self, mut updates: impl AsMut<[(BlockPos, BlockStateId)]>) {
        let changes = updates.as_mut();
        let players = self.players.load();
        if !changes.is_empty() && !players.is_empty() {
            self.send_block_changes(&players, changes);
        }
    }

    fn send_block_changes(
        &self,
        players: &[Arc<Player>],
        changes: &mut [(BlockPos, BlockStateId)],
    ) {
        let section_key = |(pos, _): &(BlockPos, BlockStateId)| {
            let section = chunk_section_from_pos(pos);
            (section.x, section.z, section.y)
        };
        changes.sort_unstable_by_key(section_key);
        let has_bedrock = players
            .iter()
            .any(|player| matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)));

        // TODO: only send packet to players who have the chunks loaded
        // TODO: Send light updates to update the wire directly next to a broken block
        for updates in changes.chunk_by(|a, b| section_key(a) == section_key(b)) {
            let section = chunk_section_from_pos(&updates[0].0);
            let chunk_pos = Vector2::new(section.x, section.z);
            let in_range = |player: &&Arc<Player>| {
                player
                    .watched_section
                    .load()
                    .is_within_distance(chunk_pos.x, chunk_pos.y)
            };

            if let [(block_pos, block_state_id)] = updates {
                self.broadcast_to_chunk_editioned(
                    chunk_pos,
                    &CBlockUpdate::new(*block_pos, i32::from(block_state_id.as_u16()).into()),
                    &CUpdateBlock::new(*block_pos, BlockState::to_be_network_id(*block_state_id)),
                );
            } else {
                Self::broadcast_java_players(
                    &CMultiBlockUpdate::new(updates),
                    players.iter().filter(in_range),
                );
                if has_bedrock {
                    for player in players.iter().filter(in_range) {
                        if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                            for (block_pos, block_state_id) in updates {
                                let packet = CUpdateBlock::new(
                                    *block_pos,
                                    BlockState::to_be_network_id(*block_state_id),
                                );
                                if let Ok(data) = client.serialize_packet(&packet) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                        }
                    }
                }
            }

            // Vanilla `broadcastBlockEntityIfNeeded`: only states with a block entity.
            for (block_pos, block_state_id) in updates {
                if !block_state_id.to_block().has_block_entity() {
                    continue;
                }
                let Some(block_entity) = self.get_block_entity(block_pos) else {
                    continue;
                };
                self.broadcast_block_entity_update(chunk_pos, *block_pos, block_entity.as_ref());
                if has_bedrock
                    && let Some(data) = block_entity.bedrock_block_actor_data(*block_state_id)
                {
                    self.broadcast_to_chunk_bedrock(
                        chunk_pos,
                        &CBlockActorData::new(*block_pos, data),
                    );
                }
            }

            if has_bedrock {
                for player in players.iter().filter(in_range) {
                    if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                        for (block_pos, block_state_id) in updates {
                            let packet = CUpdateBlock::with_layer(
                                *block_pos,
                                BlockState::to_be_network_id(bedrock_water_state(*block_state_id)),
                                1,
                            );
                            if let Ok(data) = client.serialize_packet(&packet) {
                                client.try_enqueue_packet(data);
                            }
                        }
                    }
                }
            }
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
            self.level.should_unload.store(true, Relaxed);
            let mut cleaned_chunks = self.entity_chunks_to_clean();
            if !cleaned_chunks.is_empty() {
                let world_clone = self.clone();
                if let Some(server) = self.server.upgrade() {
                    server.spawn_task(async move {
                        world_clone.retain_active_raid_entity_chunks(&mut cleaned_chunks);
                        if !cleaned_chunks.is_empty() {
                            world_clone.remove_entities_in_chunks(&cleaned_chunks).await;
                            world_clone.level.clean_entity_chunks(&cleaned_chunks);
                        }
                    });
                }
            }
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
                    self.level.spawn_task(async move {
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
        use futures::FutureExt;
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
            RegionOwner::run_group(owners, |context| async move {
                let _retained = context.retain()?;
                context.execute(apply)
            })
            .now_or_never()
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
                for &chunk in active_chunks.loaded(&self.level).iter() {
                    self.tick_chunk_weather(chunk, random_tick_speed);
                }
            }
        }

        let mut spawning_chunks = std::mem::take(
            &mut *self
                .spawning_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        // Inhabited time follows simulation distance, even outside the spawn radius.
        let loaded = active_chunks.loaded(&self.level);
        for pos in loaded.iter() {
            self.level.read_chunk_sync(pos, |chunk| {
                chunk.inhabited_time.fetch_add(1, Relaxed);
            });
        }
        if !spawn_list.is_empty() {
            let positions = if shared { loaded.as_ref() } else { &origins };
            for pos in positions {
                if let Some(chunk) = self.level.read_chunk_sync(pos, std::clone::Clone::clone) {
                    spawning_chunks.push((*pos, chunk));
                }
            }
            // Each spawn changes the mob caps for later attempts, including those in other regions.
            spawning_chunks.shuffle(&mut rng());
            for (pos, chunk) in &spawning_chunks {
                self.tick_spawning_chunk(*pos, chunk, &spawn_list, &spawn_state);
            }
        }
        spawning_chunks.clear();
        *self
            .spawning_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = spawning_chunks;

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

    pub fn sections_to_village(&self, section: SectionPos) -> i32 {
        self.portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sections_to_village(section)
    }

    pub fn is_close_to_village(&self, pos: &BlockPos, section_distance: i32) -> bool {
        section_distance <= PoiStorage::MAX_VILLAGE_DISTANCE
            && self.sections_to_village(SectionPos::of(pos)) <= section_distance
    }

    pub fn is_village(&self, pos: &BlockPos) -> bool {
        self.is_close_to_village(pos, 1)
    }

    /// Returns the y to spawn at for the given column, keeping `spawn_y` in dimensions with a
    /// ceiling where the top block is the ceiling.
    fn spawn_y_at(&self, position: Vector2<i32>, spawn_y: i32) -> i32 {
        if self.dimension.has_ceiling {
            return spawn_y;
        }
        let top = self.get_top_block(position);
        if top > self.dimension.min_y {
            top + 1
        } else {
            spawn_y
        }
    }

    /// Gets the y position of the first non air block from the top down
    pub fn get_top_block(&self, position: Vector2<i32>) -> i32 {
        let chunk_pos = Vector2::new(position.x >> 4, position.y >> 4);
        let relative_x = (position.x & 15) as usize;
        let relative_z = (position.y & 15) as usize;

        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let height = chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(
                        ChunkHeightmapType::WorldSurface,
                        position.x,
                        position.y,
                        self.dimension.min_y,
                    );

                if height >= self.dimension.min_y {
                    return height;
                }

                for y in (self.dimension.min_y..self.dimension.min_y + self.dimension.height).rev()
                {
                    if let Some(block_id) = chunk
                        .section
                        .get_block_absolute_y(relative_x, y, relative_z)
                        && !is_air(block_id)
                    {
                        return y;
                    }
                }
                self.dimension.min_y
            })
            .unwrap_or(self.dimension.min_y)
    }

    pub fn get_heightmap_height(&self, height_map: ChunkHeightmapType, x: i32, z: i32) -> i32 {
        let chunk_pos = Vector2::new(x >> 4, z >> 4);
        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(height_map, x, z, self.min_y)
            })
            .unwrap_or(self.min_y)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn spawn_bedrock_player(
        &self,
        base_config: &BasicConfiguration,
        player: Arc<Player>,
        server: &Arc<Server>,
    ) {
        static CREATIVE_CONTENT: std::sync::OnceLock<(
            Vec<CreativeGroupInfoPayload>,
            Vec<CreativeItemEntryPayload>,
        )> = std::sync::OnceLock::new();
        static DATA_DRIVEN_BLOCKS: std::sync::OnceLock<Vec<BlockProperty>> =
            std::sync::OnceLock::new();

        let level_info = server.level_info.load();
        let (rain_level, lightning_level) = {
            let weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (weather.rain_level, weather.thunder_level)
        };
        let runtime_id = player.entity_id() as u64;
        let (position, yaw, pitch) = if player.has_played_before.load(Ordering::Relaxed) {
            let position = player.position();
            let yaw = player.get_entity().yaw.load(); //info.spawn_angle;
            let pitch = player.get_entity().pitch.load();

            (position, yaw, pitch)
        } else {
            let spawn_position = Vector2::new(level_info.spawn_x, level_info.spawn_z);
            let chunk_pos = Vector2::new(level_info.spawn_x >> 4, level_info.spawn_z >> 4);
            self.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
            let pos_y = self.spawn_y_at(spawn_position, level_info.spawn_y);

            let position = Vector3::new(
                f64::from(level_info.spawn_x) + 0.5,
                f64::from(pos_y),
                f64::from(level_info.spawn_z) + 0.5,
            );
            (position, level_info.spawn_yaw, level_info.spawn_pitch)
        };

        // Keep the server-side transform aligned with the StartGame position. In
        // particular, this ensures an early disconnect persists the real spawn.
        player.living_entity.entity.set_pos(position);
        player.living_entity.entity.set_rotation(yaw, pitch);
        player.living_entity.entity.last_pos.store(position);

        // Todo make the data less spread
        let level_settings = LevelSettings {
            seed: self.level.seed.0,
            spawn_biome_type: 0,
            custom_biome_name: String::new(),
            dimension: VarInt(bedrock_dimension_id(&self.dimension)),
            generator_type: VarInt(1),
            world_gamemode: server
                .defaultgamemode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .gamemode
                .into(),
            hardcore: base_config.hardcore,
            difficulty: VarInt(level_info.difficulty as i32),
            spawn_position: BlockPos::new(
                level_info.spawn_x,
                level_info.spawn_y,
                level_info.spawn_z,
            ),
            has_achievements_disabled: false,
            editor_world_type: VarInt(0),
            is_created_in_editor: false,
            is_exported_from_editor: false,
            editor_level_migration_version: 0,
            day_cycle_stop_time: VarInt(-1),
            education_edition_offer: VarUInt(0),
            has_education_features_enabled: false,
            education_product_id: String::new(),
            rain_level,
            lightning_level,
            has_confirmed_platform_locked_content: false,
            was_multiplayer_intended: true,
            was_lan_broadcasting_intended: true,
            xbox_live_broadcast_setting: GamePublishSetting::Public,
            platform_broadcast_setting: GamePublishSetting::Public,
            commands_enabled: level_info.allow_commands,
            is_texture_packs_required: false,
            rule_data: Vec::new(),
            experiments: Experiments {
                toggles: Vec::new(),
                experiments_ever_toggled: false,
            },
            bonus_chest: false,
            has_start_with_map_enabled: false,
            // TODO Bedrock permission level are different
            permission_level: 2,
            server_simulation_distance: server
                .advanced_config
                .networking
                .bedrock
                .simulation_distance
                .get()
                .into(),
            has_locked_behavior_pack: false,
            has_locked_resource_pack: false,
            is_from_locked_world_template: false,
            is_using_msa_gamertags_only: false,
            is_from_world_template: false,
            is_world_template_option_locked: false,
            is_only_spawning_v1_villagers: false,
            is_disabling_personas: false,
            is_disabling_custom_skins: false,
            emote_chat_muted: false,
            game_version: CURRENT_BEDROCK_MC_VERSION.into(),
            limited_world_width: 0,
            limited_world_height: 0,
            new_nether: true,
            edu_shared_uri_button_name: String::new(),
            edu_shared_uri_link_uri: String::new(),
            override_force_experimental_gameplay_has_value: false,
            chat_restriction_level: 0,
            disable_player_interactions: false,
            server_editor_connection_policy: VarInt(0),
            allow_anonymous_block_drops_in_editor_worlds: false,
        };
        drop(level_info);

        let Some(client) = player.client.bedrock() else {
            return;
        };

        let start_game = CStartGame {
            entity_id: VarLong(runtime_id as _),
            runtime_entity_id: VarULong(runtime_id),
            player_gamemode: player.gamemode.load().into(),
            // Bedrock represents the local player at eye height; Pumpkin stores feet position.
            position: Vector3::new(
                position.x as f32,
                position.y as f32 + player.get_entity().entity_type.eye_height,
                position.z as f32,
            ),
            pitch,
            yaw,
            level_settings,
            level_id: String::new(),
            level_name: "Pumpkin world".to_string(),
            premium_world_template_id: String::new(),
            is_trial: false,
            // Vanilla rewind window so a tick-tagged `SetActorMotion` can replay a jump
            rewind_history_size: VarInt(40),
            server_authoritative_block_breaking: true,
            current_level_time: self.get_world_age() as _,
            enchantment_seed: VarInt(0),
            block_properties: DATA_DRIVEN_BLOCKS
                .get_or_init(|| {
                    let data = include_bytes!("../../../../assets/bedrock/data_driven_blocks.nbt");
                    let mut blocks: Vec<_> = read_gzip_compound_tag(std::io::Cursor::new(data))
                        .into_iter()
                        .flatten()
                        .filter_map(|(name, tag)| match tag {
                            NbtTag::Compound(properties) => {
                                Some(BlockProperty::new(name, properties))
                            }
                            _ => None,
                        })
                        .collect();
                    blocks.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                    blocks
                })
                .clone(),
            // TODO Make this unique
            multiplayer_correlation_id: Uuid::default().to_string(),
            enable_itemstack_net_manager: true,
            server_version: "Pumpkin Rust Server".to_string(),
            compound_id: 10,
            compound_len: VarUInt(0),
            compound_end: 0,
            block_registry_checksum: 0,
            world_template_id: Uuid::nil(),
            enable_clientside_generation: false,
            blocknetwork_ids_are_hashed: true,
            server_auth_sounds: true,
            server_join_information: None,
            telemetry: ServerTelemetryData {
                server_id: String::new(),
                scenario_id: String::new(),
                world_id: String::new(),
                owner_id: String::new(),
            },
        };
        client.send_packet(&CJigsawStructureData).await;
        client.send_packet(&CVoxelShapes).await;
        if let Ok(data) = client.serialize_packet(&start_game) {
            client.send_game_packet(data).await;
        }

        if let Ok(data) = client.serialize_packet(&CCreakingPropertySchema) {
            client.send_game_packet(data).await;
        }

        if let Ok(data) = client.serialize_packet(&CBiomeDefinitionList) {
            client.send_game_packet(data).await;
        }

        let item_registry = CItemRegistry {
            items: BedrockItem::ALL_BEDROCK_ITEMS
                .iter()
                .map(|b| ItemData {
                    item_name: b.registry_key.into(),
                    item_id: b.id,
                    is_component_based: b.component_based,
                    item_version: VarInt::from(match b.version {
                        BedrockItemVersion::Legacy => 0,
                        BedrockItemVersion::DataDriven => 1,
                        BedrockItemVersion::None => 2,
                    }),
                    component_data: b.definition_components.into(),
                })
                .collect::<Vec<_>>(),
        };
        if let Ok(data) = client.serialize_packet(&item_registry) {
            client.send_game_packet(data).await;
        }

        let (groups, entries) = CREATIVE_CONTENT.get_or_init(|| {
            let groups = pumpkin_data::bedrock_creative::CREATIVE_GROUPS
                .iter()
                .map(|g| {
                    let creative_category = match g.category {
                        1 => CreativeCategory::Construction,
                        2 => CreativeCategory::Nature,
                        3 => CreativeCategory::Equipment,
                        4 => CreativeCategory::Items,
                        5 => CreativeCategory::ItemCommandOnly,
                        _ => CreativeCategory::Undefined,
                    };
                    let icon_item = if g.icon_item_id != 0 {
                        NetworkItemDescriptor {
                            id: VarInt::from(g.icon_item_id),
                            stack_size: 1,
                            aux_value: VarUInt(g.icon_item_aux_value),
                            block_runtime_id: VarInt(0),
                            nbt_data: pumpkin_nbt::Nbt::default(),
                            place_on_blocks: Vec::new(),
                            destroy_blocks: Vec::new(),
                            shield_blocking_tick: 0,
                        }
                    } else {
                        NetworkItemDescriptor::default()
                    };

                    CreativeGroupInfoPayload {
                        creative_category,
                        name: g.name.to_string(),
                        group_icon_item: icon_item,
                    }
                })
                .collect::<Vec<_>>();

            let entries = pumpkin_data::bedrock_creative::CREATIVE_ENTRIES
                .iter()
                .enumerate()
                .map(|(i, e)| CreativeItemEntryPayload {
                    id: VarUInt((i + 1) as u32),
                    item: NetworkItemDescriptor {
                        id: VarInt::from(e.item_id),
                        stack_size: 1,
                        aux_value: VarUInt(e.item_aux_value),
                        block_runtime_id: VarInt(0),
                        nbt_data: pumpkin_nbt::Nbt::default(),
                        place_on_blocks: Vec::new(),
                        destroy_blocks: Vec::new(),
                        shield_blocking_tick: 0,
                    },
                    group_index: VarUInt(e.group_index),
                })
                .collect::<Vec<_>>();

            (groups, entries)
        });
        let creative_content = CCreativeContent { groups, entries };
        if let Ok(data) = client.serialize_packet(&creative_content) {
            client.send_game_packet(data).await;
        }

        let recipes = server.bedrock_crafting_data();
        let stonecutter_recipes = crate::net::bedrock::recipe::stonecutter_recipes(&recipes);
        let crafting_data = pumpkin_protocol::bedrock::client::CCraftingData {
            recipes,
            clean_recipes: true,
        };
        if let Ok(data) = client.serialize_packet(&crafting_data) {
            client
                .stonecutter_recipes
                .store(Arc::new(stonecutter_recipes));
            client.send_game_packet(data).await;
        }

        player.on_screen_handler_opened(&player.player_screen_handler);

        {
            let mut abilities = player
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            abilities.set_for_gamemode(player.gamemode.load());
        };

        let entity = &player.get_entity();
        let metadata = entity.bedrock_metadata();

        let actor_data = CSetActorData {
            target_runtime_id: VarULong(runtime_id),
            actor_data: metadata,
            synced_properties: PropertySyncData {
                int_entries_list: HashMap::new(),
                float_entries_list: HashMap::new(),
            },
            tick: VarULong(0),
        };
        if let Ok(data) = client.serialize_packet(&actor_data) {
            client.send_game_packet(data).await;
        }
        player.send_abilities_update();

        {
            let command_dispatcher = server.command_dispatcher.load();
            client_suggestions::send_bedrock_commands_packet(&player, server, &command_dispatcher);
        };

        client
            .enqueue_client_packet(&CUpdateAttributes {
                target_runtime_id: VarULong(runtime_id),
                attribute_list: vec![
                    AttributeData {
                        min_value: 0.0,
                        max_value: 3.402_823_5E38,
                        current_value: 0.1,
                        default_min_value: 0.0,
                        default_max_value: 3.402_823_5E38,
                        default_value: 0.1,
                        name: "minecraft:movement".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 3.402_823_5E38,
                        current_value: 0.02,
                        default_min_value: 0.0,
                        default_max_value: 3.402_823_5E38,
                        default_value: 0.02,
                        name: "minecraft:underwater_movement".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 1.0,
                        current_value: 0.08,
                        default_min_value: 0.0,
                        default_max_value: 1.0,
                        default_value: 0.08,
                        name: "minecraft:gravity".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 400.0,
                        current_value: 400.0,
                        default_min_value: 0.0,
                        default_max_value: 400.0,
                        default_value: 400.0,
                        name: "minecraft:air".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 20.0,
                        current_value: player.living_entity.health.load(),
                        default_min_value: 0.0,
                        default_max_value: 20.0,
                        default_value: 20.0,
                        name: "minecraft:health".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 20.0,
                        current_value: player.hunger_manager.level.load().into(),
                        default_min_value: 0.0,
                        default_max_value: 20.0,
                        default_value: 20.0,
                        name: "minecraft:player.hunger".to_string(),
                        modifiers: Vec::new(),
                    },
                ],
                tick: VarULong(0),
            })
            .await;

        let gameprofile = &player.gameprofile;
        self.broadcast_new_player(&player, Some(gameprofile.id));

        // Vanilla `level.addNewPlayer`: in-range viewers get the spawn from the tracker.
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);

        self.send_player_equipment(&player);
        player
            .living_entity
            .send_current_equipment_attribute_modifiers();

        // Broadcast metadata to Java players so they can correctly interact with the new player
        let skin_parts = player.config.load().skin_parts;

        self.broadcast_skin_parts(
            &[gameprofile.id],
            runtime_id as i32,
            skin_parts,
            &actor_data,
        );

        let players = server.player_list();
        for existing in players.iter().filter(|p| {
            p.gameprofile.id != gameprofile.id && p.tab_list_listed.load(Ordering::Relaxed)
        }) {
            Self::enqueue_bedrock_player_list_entry(
                server,
                client,
                existing,
                &existing.bedrock_player_list(),
            );
        }
        // Actors come from the tracker, in range only.
        self.pair_new_player_with_tracked_entities(&player);
        player.has_played_before.store(true, Ordering::Relaxed);

        self.announce_player_join(&player, server).await;
    }

    /// Fires the join event after a player has entered this world.
    pub async fn announce_player_join(&self, player: &Arc<Player>, server: &Arc<Server>) {
        player.restore_embedded_vehicle();
        let msg_comp = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_PLAYER_JOINED,
            translation::bedrock::MULTIPLAYER_PLAYER_JOINED,
            [TextComponent::text(player.gameprofile.name.clone())],
        )
        .color_named(NamedColor::Yellow);

        let mut event = PlayerJoinEvent::new(player.clone(), msg_comp);
        event = server.plugin_manager.fire(server, event).await;

        if let Some(client) = player.client.java()
            && player.client.spawn_pending()
        {
            use crate::net::java::JoinEventState;
            // End-of-hook changes must persist even if the hook disconnected the player.
            client.join_event.store(JoinEventState::Finished);
            if client.is_closed() || server.stop_token.is_cancelled() {
                return;
            }
            if !event.cancelled {
                client.join_event.store(JoinEventState::Announced);
            }
        }
        if !event.cancelled {
            server.broadcast_editioned(
                &CSystemChatMessage::new(&event.join_message, false),
                &Self::component_to_bedrock_text(
                    &event.join_message,
                    pumpkin_util::translation::Locale::EnUs,
                ),
            );
            info!("{}", event.join_message.to_pretty_console());
        }
        server.notify_update_if_op(player);
    }

    fn place_login_player(
        &self,
        player: &Arc<Player>,
        visit: u32,
        epoch: u32,
        position: Vector3<f64>,
        yaw: f32,
        pitch: f32,
    ) -> bool {
        // Serialize the initial placement with teleport reservations. Release
        // the lock before loading chunks or invoking packet handlers.
        let _pending = player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.has_player_visit(player, visit)
            || player.chunk_send_epoch.load(Ordering::Acquire) != epoch
        {
            return false;
        }
        let entity = player.get_entity();
        entity.set_pos(position);
        entity.set_rotation(yaw, pitch);
        entity.last_pos.store(position);
        true
    }

    #[expect(clippy::too_many_lines)]
    pub async fn spawn_java_player(
        &self,
        base_config: &BasicConfiguration,
        player: &Arc<Player>,
        server: &Arc<Server>,
    ) -> bool {
        let visit = player.world_visit();
        let request = player.get_entity().teleport_revision();
        let epoch = player.chunk_send_epoch.load(Ordering::Acquire);
        let still_here = || self.has_player_visit(player, visit);
        let initial_position_current =
            || still_here() && player.chunk_send_epoch.load(Ordering::Acquire) == epoch;
        let dimensions: Vec<ResourceLocation> = server
            .dimensions
            .iter()
            .map(|d| ResourceLocation::from(d.minecraft_name))
            .collect();

        // This code follows the vanilla packet order
        let entity_id = player.entity_id();
        let gamemode = player.gamemode.load();
        debug!(
            "spawning player {}, entity id {}",
            player.gameprofile.name, entity_id
        );

        let Some(client) = player.client.java() else {
            return false;
        };
        if client.is_closed() || server.stop_token.is_cancelled() {
            return false;
        }
        let last_death_location = player
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // Send the login packet for our new player
        client
            .send_packet(&CLogin::new(
                entity_id,
                base_config.hardcore,
                &dimensions,
                server
                    .advanced_config
                    .networking
                    .java
                    .max_players
                    .try_into()
                    .unwrap_or(u16::MAX.into()),
                server
                    .advanced_config
                    .networking
                    .java
                    .view_distance
                    .get()
                    .into(), //  TODO: view distance
                server
                    .advanced_config
                    .networking
                    .java
                    .simulation_distance
                    .get()
                    .into(), // TODO: sim view dinstance
                false,
                true,
                false,
                PlayerSpawnData::new(
                    self.dimension.clone(),
                    biome::hash_seed(self.level.seed.0), // seed
                    gamemode as u8,
                    player
                        .previous_gamemode
                        .load()
                        .map_or(-1, |gamemode| gamemode as i8),
                    false,
                    self.is_flat(),
                    last_death_location,
                    VarInt(player.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                    self.sea_level.into(),
                ),
                server.advanced_config.networking.java.online_mode,
                // This should stay true even when reports are disabled.
                // It prevents the annoying popup when joining the server.
                true,
            ))
            .await;

        // tab list before `level.addNewPlayer`.
        // Java drops a player spawn whose info entry is missing and never retries,
        // so this must precede entity tracking and the first chunks.
        self.broadcast_new_player(player, None);

        let mut players = server.player_list();
        players.retain(|p| p.gameprofile.id != player.gameprofile.id);
        Self::enqueue_java_player_list_snapshot(
            server,
            client,
            &players,
            base_config.allow_chat_reports,
        );

        // Send the current ticking state to the new player so they are in sync.
        server.tick_rate_manager.update_joining_player(player).await;

        // Permissions
        player.send_permission_lvl_update();

        // Difficulty of the world
        player.send_difficulty_update();
        {
            let command_dispatcher = server.command_dispatcher.load();

            client_suggestions::send_c_commands_packet(player, server, &command_dispatcher);
        };
        if client.version.load() < JavaMinecraftVersion::V_1_20_2
            && client.version.load() >= JavaMinecraftVersion::V_1_13
        {
            server.send_tags(client);
        }

        if initial_position_current() {
            let (position, yaw, pitch) = if player.has_played_before.load(Ordering::Relaxed) {
                let position = player.position();
                let yaw = player.get_entity().yaw.load(); //info.spawn_angle;
                let pitch = player.get_entity().pitch.load();

                (position, yaw, pitch)
            } else {
                let info = &self.level_info.load();
                let spawn_position = Vector2::new(info.spawn_x, info.spawn_z);
                let chunk_pos = Vector2::new(info.spawn_x >> 4, info.spawn_z >> 4);
                tokio::select! {
                    () = client.await_close_interrupt() => return false,
                    () = self.level.get_or_fetch_chunk(chunk_pos, |_| ()) => {}
                }
                let pos_y = self.spawn_y_at(spawn_position, info.spawn_y);

                let position = Vector3::new(
                    f64::from(info.spawn_x) + 0.5,
                    f64::from(pos_y),
                    f64::from(info.spawn_z) + 0.5,
                );
                (position, info.spawn_yaw, info.spawn_pitch)
            };

            if self.place_login_player(player, visit, epoch, position, yaw, pitch) {
                if client.is_closed() || server.stop_token.is_cancelled() {
                    return false;
                }
                chunker::update_position(player);
                if !self.send_center_chunk(player).await
                    || client.is_closed()
                    || server.stop_token.is_cancelled()
                {
                    return false;
                }

                debug!("Sending player teleport to {}", player.gameprofile.name);
                if initial_position_current() {
                    player.send_initial_teleport(position, yaw, pitch, request, epoch);
                }
            }
        }

        if still_here() {
            // Vanilla pairs after the teleport; range, watched section and chunk readiness need the spawn position.
            self.pair_new_player_with_tracked_entities(player);

            // Vanilla `level.addNewPlayer`: in-range viewers get the spawn from the tracker.
            self.track_player_visit(player, visit);
        }

        if still_here() {
            // Broadcast metadata to Java players so they can correctly interact with the new player
            let skin_parts = player.config.load().skin_parts;

            self.broadcast_skin_parts(
                &[player.gameprofile.id],
                entity_id,
                skin_parts,
                &CSetActorData {
                    target_runtime_id: VarULong(entity_id as u64),
                    actor_data: player.get_entity().bedrock_metadata(),
                    synced_properties: PropertySyncData {
                        int_entries_list: HashMap::new(),
                        float_entries_list: HashMap::new(),
                    },
                    tick: VarULong(0),
                },
            );

            // Sync existing players' world-local entity data.
            let id = player.gameprofile.id;
            for existing_player in self
                .players
                .load()
                .iter()
                .filter(|c| c.gameprofile.id != id)
            {
                if !still_here() {
                    break;
                }
                let config = existing_player.config.load();
                let mut buf = Vec::new();
                {
                    let meta = Metadata::new(
                        pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
                        config.skin_parts,
                    );
                    let _ = meta.write(&mut buf, &CURRENT_MC_VERSION);
                };
                {
                    let meta = Metadata::new(
                        pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
                        config.skin_parts,
                    );
                    let _ = meta.write(&mut buf, &CURRENT_MC_VERSION);
                };
                drop(config);
                // END
                buf.put_u8(255);
                client
                    .enqueue_client_packet(&CSetEntityMetadata::new(
                        existing_player.get_entity().entity_id.into(),
                        buf.into(),
                    ))
                    .await;

                if still_here() {
                    let held_item = existing_player.inventory.held_item();
                    let equipment_list = {
                        let mut equipment_list =
                            vec![(EquipmentSlot::MAIN_HAND.discriminant(), held_item.clone())];

                        let equipment_guard = existing_player
                            .inventory
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        for (slot, item_stack) in &equipment_guard.equipment {
                            equipment_list.push((slot.discriminant(), item_stack.clone()));
                        }
                        equipment_list
                    };

                    let equipment: Vec<(i8, ItemStackSerializer)> = equipment_list
                        .iter()
                        .map(|(slot, stack)| (*slot, ItemStackSerializer::from(stack.clone())))
                        .collect();

                    let je_packet =
                        CSetEquipment::new(existing_player.entity_id().into(), equipment);

                    let be_mob_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
                        target_runtime_id: (existing_player.entity_id() as u64).into(),
                        item: (&held_item).into(),
                        slot: 0,
                        selected_slot: 0,
                        container_id: 0,
                    };

                    player
                        .client
                        .enqueue_packet_editioned(&je_packet, &be_mob_equipment)
                        .await;
                }
            }
        }
        player.send_client_information();

        player.send_abilities_update();

        // Sync selected slot
        player.enqueue_set_held_item_packet(&CSetSelectedSlot::new(
            player.get_inventory().get_selected_slot() as i8,
        ));

        if still_here() && client.version.load() >= JavaMinecraftVersion::V_1_20_2 {
            // Start waiting for level chunks. Sets the "Loading Terrain" screen (Added in 1.20.2)
            debug!("Sending waiting chunks to {}", player.gameprofile.name);
            client
                .send_packet(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0))
                .await;
        }

        if still_here() {
            self.worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .init_client(client);
        }
        if still_here() {
            player.send_time(self);
        }

        // Sends initial scoreboard state
        server.initialize_scoreboard(player);

        if still_here() {
            let (spawn_block_pos, yaw, pitch, spawn_dimension) = {
                let level_info_lock = self.level_info.load();
                (
                    BlockPos::new(
                        level_info_lock.spawn_x,
                        level_info_lock.spawn_y,
                        level_info_lock.spawn_z,
                    ),
                    level_info_lock.spawn_yaw,
                    level_info_lock.spawn_pitch,
                    level_info_lock.spawn_dimension.clone(),
                )
            };

            client
                .send_packet(&CPlayerSpawnPosition::new(
                    spawn_block_pos,
                    yaw,
                    pitch,
                    spawn_dimension,
                ))
                .await;

            // Send initial weather state
            let (is_raining, rain_level, thunder_level) = {
                let weather = self
                    .weather
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (
                    weather.raining,
                    weather.rain_level.clamp(0.0, 1.0),
                    weather.thunder_level.clamp(0.0, 1.0),
                )
            };
            if is_raining {
                for (event, level) in [
                    (GameEvent::BeginRaining, 0.0),
                    (GameEvent::RainLevelChange, rain_level),
                    (GameEvent::ThunderLevelChange, thunder_level),
                ] {
                    if !still_here() {
                        break;
                    }
                    client
                        .enqueue_client_packet(&CGameEvent::new(event, level))
                        .await;
                }
            }
        }
        let player_bossbars = server
            .bossbars
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_player_bars(&player.gameprofile.id)
            .map(|bars| bars.into_iter().cloned().collect::<Vec<_>>());
        if let Some(bossbars) = player_bossbars {
            for bossbar in &bossbars {
                player.send_bossbar(bossbar);
            }
        }

        player.has_played_before.store(true, Ordering::Relaxed);
        player.on_screen_handler_opened(&player.player_screen_handler);

        player.send_active_effects();
        player.breath_manager.send_air_supply(player);
        player.world().send_player_equipment(player);
        player
            .living_entity
            .send_current_equipment_attribute_modifiers();

        // TODO: send `CUpdateRecipes` here and on a reload, like vanilla `PlayerList`: the client
        // lists the stonecutter recipes from it.
        if let crate::net::ClientPlatform::Java(java_client) = player.client.as_ref()
            && server.advanced_config.recipe.send_recipes
            && java_client.version.load() >= JavaMinecraftVersion::V_1_21_2
        {
            let settings_packet = CRecipeBookSettings::default_closed();
            if let Ok(data) = java_client.serialize_packet(&settings_packet) {
                java_client.send_packet_now(data).await;
            }
            let dynamic_recipes = server.recipe_manager.get_dynamic_recipes();
            let add_packet = CRecipeBookAdd::new(true, &dynamic_recipes);
            if let Ok(data) = java_client.serialize_packet(&add_packet) {
                java_client.send_packet_now(data).await;
            }
        }
        if client.is_closed() || server.stop_token.is_cancelled() {
            return false;
        }
        player.world().announce_player_join(player, server).await;
        !client.is_closed() && !server.stop_token.is_cancelled()
    }

    fn send_player_equipment(&self, from: &Player) {
        let held_item = from.inventory.held_item();
        let mut equipment_list = vec![(EquipmentSlot::MAIN_HAND.discriminant(), held_item.clone())];

        let equipment_guard = from
            .inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (slot, item_stack) in &equipment_guard.equipment {
            equipment_list.push((slot.discriminant(), item_stack.clone()));
        }
        drop(equipment_guard);

        let equipment: Vec<(i8, ItemStackSerializer)> = equipment_list
            .iter()
            .map(|(slot, stack)| (*slot, ItemStackSerializer::from(stack.clone())))
            .collect();
        let je_packet = CSetEquipment::new(from.entity_id().into(), equipment);

        let be_mob_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
            target_runtime_id: (from.entity_id() as u64).into(),
            item: (&held_item).into(),
            slot: 0,
            selected_slot: 0,
            container_id: 0,
        };
        let be_offhand_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
            target_runtime_id: (from.entity_id() as u64).into(),
            item: (&from.inventory.get_slot(
                pumpkin_inventory::player::player_inventory::PlayerInventory::OFF_HAND_SLOT,
            ))
                .into(),
            slot: 0,
            selected_slot: 0,
            container_id: 119,
        };
        let be_armor_equipment = from.living_entity.bedrock_armor_packet(&[]);

        self.send_to_tracking_players_editioned(from.get_entity(), &je_packet, &be_mob_equipment);
        self.send_to_tracking_players_bedrock(from.get_entity(), &be_offhand_equipment);
        self.send_to_tracking_players_bedrock(from.get_entity(), &be_armor_equipment);
    }

    pub fn send_world_info(&self, player: &Arc<Player>) {
        if let ClientPlatform::Java(client) = player.client.as_ref() {
            self.worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .init_client(client);
        }

        player.send_time(self);

        // TODO: World spawn (compass stuff)

        if let ClientPlatform::Java(client) = player.client.as_ref()
            && client.version.load() >= JavaMinecraftVersion::V_1_20_2
        {
            player.try_send_client_packet(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0));
        }

        player.send_client_information();
        // The client just re-created the player entity (respawn or dimension change), so
        // it dropped its entity data; push it again or things like the second skin layer
        // stay hidden until the next change.
        player.get_entity().refresh_synced_data();

        chunker::update_position(player);
        // Update commands

        player.set_health(20.0);
    }

    pub(crate) fn despawn_dead_java_player_for_bedrock(&self, subject: &Entity) {
        let Some(player) = self.get_player_by_id(subject.entity_id) else {
            return;
        };
        if matches!(player.client.as_ref(), ClientPlatform::Java(_)) {
            self.broadcast_to_chunk_bedrock(
                subject.chunk_pos.load(),
                &CRemoveActor::new(VarLong(subject.entity_id.into())),
            );
        }
    }

    async fn refresh_java_player_for_bedrock(&self, subject: &Player) {
        if !matches!(subject.client.as_ref(), ClientPlatform::Java(_)) {
            return;
        }

        let (player_list, add_player) = subject.bedrock_spawn_packets();
        let remove = CRemoveActor::new(VarLong(subject.entity_id().into()));

        let Some(tracked) = self.entity_tracker.get_tracked_entity(subject.entity_id()) else {
            return;
        };
        for recipient in self.players.load().iter() {
            if tracked.is_seen_by(&recipient.gameprofile.id)
                && let ClientPlatform::Bedrock(client) = recipient.client.as_ref()
            {
                client.send_packet(&remove).await;
                client.send_packet(&player_list).await;
                client.send_packet(&add_player).await;
                if !subject.tab_list_listed.load(Ordering::Relaxed)
                    && let Ok(data) =
                        client.serialize_packet(&subject.bedrock_player_list_removal())
                {
                    let id = subject.gameprofile.id;
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| {
                            let visibility = subject
                                .tab_list_visibility
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            (!subject.tab_list_listed.load(Ordering::Relaxed)).then_some(visibility)
                        },
                        |extra| {
                            entity_tracker::TrackedEntity::without_list_entry(
                                extra,
                                id,
                                CPlayerList::ACTION_REMOVE,
                            )
                        },
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn respawn_player(self: &Arc<Self>, player: &Arc<Player>, alive: bool) {
        player.cancel_vehicle_restore();
        let last_death_location = player
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let data_kept = u8::from(alive);

        let server = self.server.upgrade();
        let default_world = server
            .as_ref()
            .map_or_else(|| self.clone(), |s| s.find_respawn_dimension());

        // Copy spawn info from default world level_info to avoid holding lock across await
        let (spawn_x, spawn_y, spawn_z, spawn_yaw, spawn_pitch, keep_inventory) = {
            let info = default_world.level_info.load();
            (
                info.spawn_x,
                info.spawn_y,
                info.spawn_z,
                info.spawn_yaw,
                info.spawn_pitch,
                info.game_rules.keep_inventory,
            )
        };

        // Get respawn position and dimension
        let (position, yaw, pitch, respawn_dimension) = if let Some(respawn) =
            player.calculate_respawn_point(true).await
        {
            (
                respawn.position,
                respawn.yaw,
                respawn.pitch,
                respawn.dimension,
            )
        } else {
            // No valid respawn point - send notification if player had one set
            if player
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            {
                player
                    .send_client_packet(&CGameEvent::new(GameEvent::NoRespawnBlockAvailable, 0.0))
                    .await;
                let mut guard = player
                    .respawn_point
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(point) = guard.as_ref()
                    && !point.force
                {
                    *guard = None;
                }
            }

            // FIXME: This spawn position calculation is incorrect. Should use vanilla's
            // proper spawn position calculation (see #1381). The y-level calculation
            // needs to account for spawn radius and find a safe spawn position.
            let chunk_pos = Vector2::new(spawn_x >> 4, spawn_z >> 4);
            default_world
                .level
                .get_or_fetch_chunk(chunk_pos, |_| ())
                .await;
            let pos_y = default_world.spawn_y_at(Vector2::new(spawn_x, spawn_z), spawn_y);

            (
                Vector3::new(
                    f64::from(spawn_x) + 0.5,
                    f64::from(pos_y),
                    f64::from(spawn_z) + 0.5,
                ),
                spawn_yaw,
                spawn_pitch,
                default_world.dimension.clone(),
            )
        };

        let mut spawn_loc_event = crate::plugin::api::events::player::player_spawn_location::PlayerSpawnLocationEvent::new(
            player.clone(),
            position,
        );
        if let Some(ref s) = server {
            spawn_loc_event = s.plugin_manager.fire(s, spawn_loc_event).await;
        }
        let position = spawn_loc_event.spawn_pos;

        // Candidate destination world for a cross-dimension respawn.
        let candidate_world = if respawn_dimension == self.dimension {
            None
        } else {
            server.as_ref().map_or_else(
                || {
                    warn!("Could not get server for cross-dimension respawn");
                    None
                },
                |s| {
                    let worlds = s.worlds.load();
                    worlds
                        .iter()
                        .find(|w| w.dimension == respawn_dimension)
                        .cloned()
                },
            )
        };

        // Fire PlayerChangeWorldEvent (cancellable) before the transfer; it runs before
        // the non-cancellable PlayerRespawnEvent, which observes the resolved world.
        let (resolved_world, position, yaw, pitch) = if let Some(new_world) = candidate_world {
            if let Some(ref s) = server {
                let mut event = PlayerChangeWorldEvent {
                    player: player.clone(),
                    previous_world: self.clone(),
                    new_world: new_world.clone(),
                    position,
                    yaw,
                    pitch,
                    cancelled: false,
                };
                event = s.plugin_manager.fire(s, event).await;

                if event.cancelled {
                    (None, position, yaw, pitch)
                } else {
                    let destination = event.new_world;
                    let position = event.position;
                    let yaw = event.yaw;
                    let pitch = event.pitch;

                    // Skip the transfer if redirected back to the current world.
                    if destination.uuid != self.uuid {
                        if !destination.can_enter_chunk(player, position).await {
                            return;
                        }
                        debug!(
                            "Cross-dimension respawn: {} -> {}",
                            self.dimension.minecraft_name, destination.dimension.minecraft_name
                        );

                        // Detach from the old world before publishing into the new one, so no
                        // observer sees the player in a world whose chunk manager doesn't match.
                        if self.remove_player(player, false).await.is_none() {
                            return;
                        }
                        player.unload_watched_chunks(self).await;
                        player.change_world_chunks(&self.level, &destination);
                        destination.insert_transferred_player(player, position, yaw, pitch);
                    }

                    (Some(destination), position, yaw, pitch)
                }
            } else {
                warn!("Server dropped during cross-dimension respawn");
                (None, position, yaw, pitch)
            }
        } else {
            if respawn_dimension != self.dimension {
                warn!(
                    "Target world {:?} not found, using world spawn in {:?}",
                    respawn_dimension, self.dimension
                );
            }
            (None, position, yaw, pitch)
        };

        // Cancelled or unresolved cross-dimension respawns fall back to the current
        // world's spawn below; otherwise the resolved values from the event apply.
        let (target_world, position, yaw, pitch) = resolved_world.as_ref().map_or_else(
            || (self.clone(), position, yaw, pitch),
            |new_world| (new_world.clone(), position, yaw, pitch),
        );

        if target_world.uuid == self.uuid && !target_world.can_enter_chunk(player, position).await {
            return;
        }

        // Notify plugins that the player has respawned (non-cancellable).
        if let Some(server) = self.server.upgrade() {
            server
                .plugin_manager
                .fire(
                    &server,
                    PlayerRespawnEvent::new(
                        player.clone(),
                        self.clone(),
                        target_world.clone(),
                        position,
                        yaw,
                        pitch,
                        alive,
                    ),
                )
                .await;
        }

        // Send respawn packet with target dimension (using send_packet_now to ensure proper order)
        player
            .send_client_packet(&CRespawn::new(
                PlayerSpawnData::new(
                    target_world.dimension.clone(),
                    biome::hash_seed(target_world.level.seed.0),
                    player.gamemode.load() as u8,
                    player.gamemode.load() as i8,
                    false,
                    target_world.is_flat(),
                    last_death_location,
                    VarInt(player.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                    target_world.sea_level.into(),
                ),
                data_kept,
            ))
            .await;

        // Inform the client of the default spawn position so the client doesn't
        // fall back to (0, 2, 0) while the world reloads (fixes rubberbanding).
        // This must be sent after the CRespawn packet for proper client positioning.
        let spawn_block_pos = BlockPos(Vector3::new(
            position.x.round() as i32,
            position.y.round() as i32,
            position.z.round() as i32,
        ));
        let bedrock_dimension = bedrock_dimension_id(&target_world.dimension);
        player
            .send_packet_now_editioned(
                &CPlayerSpawnPosition::new(
                    spawn_block_pos,
                    yaw,
                    pitch,
                    target_world.dimension.minecraft_name.to_string(),
                ),
                &pumpkin_protocol::bedrock::client::CSetSpawnPosition {
                    spawn_position_type:
                        pumpkin_protocol::bedrock::client::SpawnPositionType::WorldRespawn,
                    block_position: spawn_block_pos,
                    dimension_type: bedrock_dimension.into(),
                    spawn_block_pos,
                },
            )
            .await;

        // Vanilla `restartClientLoadTimerAfterRespawn`: invulnerable and still until loaded
        player.set_client_loaded(false);
        player.reset_scoreboard_values_on_respawn(keep_inventory);
        if !keep_inventory {
            player.set_experience(0, 0.0, 0);
            player.inventory.clear();
        }

        player.get_entity().set_pos(position);
        player.get_entity().set_rotation(yaw, pitch);
        player.get_entity().last_pos.store(position);
        // Restore health last so pickups only resume at the respawn position.
        player.living_entity.reset_state();

        player.send_permission_lvl_update();

        player.hunger_manager.restart();

        // TODO: difficulty, exp bar, status effect

        // Registered after positioning; a same-dimension respawn keeps its client entities.
        if target_world.uuid == self.uuid {
            // Clients never remove a dead entity themselves, so viewers would keep the corpse.
            target_world
                .entity_tracker
                .respawn_entity(&(player.clone() as Arc<dyn EntityBase>), &target_world);
        } else {
            target_world.add_arriving_player(player);
            target_world
                .entity_tracker
                .repair_respawned_player(player, &target_world);
        }

        player
            .living_entity
            .send_current_equipment_attribute_modifiers();
        player
            .living_entity
            .apply_and_send_equipment_attribute_modifiers(&[(
                pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND,
                player.inventory.held_item(),
            )]);

        // Load chunks and send world info FIRST (before teleport packet)
        target_world.send_world_info(player);
        if !target_world.send_center_chunk(player).await {
            return;
        }

        // Send teleport packet after at least the center chunk was delivered
        player.request_teleport(position, yaw, pitch);

        target_world.refresh_java_player_for_bedrock(player).await;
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

    fn restore_untracked_vehicles(&self, player: &Arc<Player>, entities: &[Arc<dyn EntityBase>]) {
        // Tracked carriers restore after the initial passenger snapshot. This
        // also covers a pending chunk delivery or a retry on a busy carrier.
        for entity in entities {
            let base = entity.get_entity();
            if !base.is_removed() && !self.entity_tracker.has_entity_with_id(base.entity_id) {
                player.try_restore_vehicle(entity);
            }
        }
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
                            return None;
                        }
                        match world.try_activate_entity_chunk(&candidate) {
                            Ok(entities) => world.restore_untracked_vehicles(&player, &entities),
                            Err(_) if candidate.live.load(Ordering::Acquire) => {
                                world.entity_tracker.update_player_chunks(
                                    &player,
                                    &world,
                                    &[position],
                                );
                            }
                            Err(wait) => {
                                return world
                                    .level
                                    .read_entity_chunk_sync(&position, |current| {
                                        Arc::ptr_eq(current, &candidate).then_some(wait)
                                    })
                                    .flatten();
                            }
                        }
                        None
                    },
                )
                .await;
            match result {
                Ok(Some(Some(wait))) => tokio::select! {
                    () = player.client.await_close_interrupt() => return,
                    () = self.level.cancel_token.cancelled() => return,
                    () = async {
                        match wait {
                            ActivationWait::Chunk => drop(chunk.activation_lock.lock().await),
                            ActivationWait::Uuid(id) => self.entity_index.wait_for_uuid(id).await,
                        }
                    } => {}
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
        if self
            .level
            .spawn_task(async move {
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
            })
            .is_none()
        {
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
        self.try_activate_entity_chunk(chunk).ok()
    }

    fn try_activate_entity_chunk(
        self: &Arc<Self>,
        chunk: &SyncEntityChunk,
    ) -> Result<Vec<Arc<dyn EntityBase>>, ActivationWait> {
        let position = Vector2::new(chunk.x, chunk.z);
        // An unsupported entity file leaves an uncached placeholder. Only the
        // loader may publish a chunk, or a later save could overwrite that file.
        let data = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _activation = chunk
            .activation_lock
            .try_lock()
            .map_err(|_| ActivationWait::Chunk)?;
        if chunk.live.load(Ordering::Acquire)
            || self
                .level
                .read_entity_chunk_sync(&position, |current| Arc::ptr_eq(current, chunk))
                != Some(true)
        {
            return Err(ActivationWait::Chunk);
        }
        let mut entity_nbts = data.clone();
        drop(data);
        // filter_claims consumes the one-time permission to restore dormant
        // vehicles. Reserve every saved UUID before consuming any permission.
        let mut ids = Vec::new();
        for record in &entity_nbts {
            crate::data::player_server::vehicle_ids(record, &mut ids);
        }
        let mut reservations = FxHashMap::default();
        for id in ids {
            if let std::collections::hash_map::Entry::Vacant(slot) = reservations.entry(id) {
                slot.insert(
                    self.entity_index
                        .try_claim_entity_uuid(id, || false)
                        .ok_or(ActivationWait::Uuid(id))?,
                );
            }
        }
        if let Some(server) = self.server.upgrade() {
            server
                .player_data_storage
                .filter_claims(self, position, &mut entity_nbts);
        }
        self.generated_spawns
            .exclude_arrivals(position, &mut entity_nbts);
        let mut entities = Vec::new();
        let mut accepted_ids = FxHashSet::default();
        for entity_nbt in &entity_nbts {
            let mut members = load_saved_entities(entity_nbt, self);
            if let Some(id) = entity_nbt.get_uuid(Self::PENDING_STRUCTURE_SPAWN)
                && let Some(spawn) = members.iter().find(|e| e.get_entity().entity_uuid == id)
                && self.entity_spawn_cancelled(spawn.as_ref())
            {
                continue;
            }
            members.retain(|entity| {
                let base = entity.get_entity();
                // Records without a UUID receive a fresh one during loading.
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    reservations.entry(base.entity_uuid)
                {
                    let Some(guard) = self.try_claim_entity_uuid(base.entity_uuid) else {
                        base.unlink_rejected_load();
                        return false;
                    };
                    slot.insert(guard);
                }
                if base.is_removed()
                    || !accepted_ids.insert(base.entity_uuid)
                    || self.vehicle_registered(&[base.entity_uuid])
                    || self.get_player_by_uuid(base.entity_uuid).is_some()
                {
                    base.unlink_rejected_load();
                    return false;
                }
                true
            });
            let start = entities.len();
            for entity in members {
                if self.publish_loaded_entity(&entity) {
                    entities.push(entity);
                } else {
                    entity.get_entity().unlink_rejected_load();
                }
            }
            // The original record determines which accepted entities share a
            // durable copy, even if a riding link was rejected during loading.
            let accepted = &entities[start..];
            if entity_nbt.get_list("Passengers").is_some() {
                self.generated_spawns.track(position, accepted);
            } else {
                self.generated_spawns.remember_loaded(position, accepted);
            }
        }
        drop(reservations);
        entities.extend(self.register_generated_entities(chunk).unwrap_or_default());
        chunk.activation_revision.fetch_add(1, Ordering::Release);
        chunk.live.store(true, Ordering::Release);
        self.level
            .queue_entity_tick_update(Vector2::new(chunk.x, chunk.z));
        Ok(entities)
    }

    fn publish_loaded_entity(&self, entity: &Arc<dyn EntityBase>) -> bool {
        match entity.get_mob() {
            Some(mob) => mob.mob_init_data_tracker(),
            None => entity.init_data_tracker(),
        }

        entity.clear_motion_on_chunk_load();
        let raider = entity
            .get_mob()
            .and_then(|mob| mob.as_raider())
            .filter(|raider| raider.get_raider_data().raid_id.load().is_some());
        let _raids_tick = raider.map(|_| {
            self.raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if !self.publish_reserved_entity(entity, None) {
            return false;
        }
        if let Some(raider) = raider {
            raider.register_restored_raid_membership();
        }
        true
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
        let Ok(_activation) = chunk.activation_lock.try_lock() else {
            self.pending_activation.push(position);
            return Vec::new();
        };
        drop(data);
        if !chunk.live.load(Ordering::Acquire) {
            return Vec::new();
        }
        let Some(entities) = self.register_generated_entities(&chunk) else {
            return Vec::new();
        };
        chunk.activation_revision.fetch_add(1, Ordering::Release);
        entities
    }

    fn register_generated_entities(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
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
                    self.spawn_generated_entity(&entity, &mut finalized, || {
                        if !self.add_entity_silent(entity.clone()) {
                            return false;
                        }
                        entities.push(entity.clone());
                        true
                    });
                }
                GenerationSpawn::Structure { .. } => {
                    self.spawn_generated_entity(&entity, &mut finalized, || {
                        self.spawn_entity(entity.clone())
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
    ) {
        // A jockey can choose an existing chicken. Only a new mount belongs to this batch.
        let mount = entity
            .get_mob()
            .and_then(|mob| mob.get_mob_entity().pending_vehicle())
            .filter(|vehicle| {
                self.get_entity_by_id(vehicle.get_entity().entity_id)
                    .is_none()
            });
        if !spawn() {
            return;
        }
        if let Some(mount) = mount {
            finalized.push(mount);
        }
        finalized.push(entity.clone());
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

    /// Adds a player to the world and broadcasts a join message if enabled.
    ///
    /// This function takes a player's UUID and an `Arc<Player>` reference.
    /// It inserts the player into the world's `current_players` map using the UUID as the key.
    /// Additionally, it broadcasts a join message to all connected players in the world.
    ///
    /// # Arguments
    ///
    /// * `player`: An `Arc<Player>` reference to the player object.
    pub fn add_player(&self, player: &Arc<Player>) -> Result<(), String> {
        self.insert_player(player);
        // Entity tracking starts in the spawn path, after the tab list reached viewers.
        if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            self.broadcast_new_player(player, Some(player.gameprofile.id));
            self.entity_tracker
                .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);
        }
        Ok(())
    }

    pub(crate) fn insert_transferred_player(
        self: &Arc<Self>,
        player: &Arc<Player>,
        position: Vector3<f64>,
        yaw: f32,
        pitch: f32,
    ) {
        // The destination can tick this player as soon as it sees the list.
        // Install the new coordinates before publishing the player or sending packets.
        let entity = player.get_entity();
        entity.set_world(self.clone());
        entity.set_pos(position);
        entity.set_rotation(yaw, pitch);
        entity.last_pos.store(position);
        self.insert_player(player);
    }

    pub(crate) fn insert_player(&self, player: &Arc<Player>) {
        let registration = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if player.is_disconnecting() {
            return;
        }
        self.players.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        self.regions()
            .add_member(RegionMember::Player(player.entity_id()), || {
                player.get_entity().chunk_pos.load()
            });
        drop(registration);
        self.update_sleeping_player_list();
    }

    pub(crate) fn detach_region_member(&self, member: RegionMember) {
        let _registration = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.regions().remove_member(member);
    }

    fn broadcast_new_player(&self, player: &Player, except: Option<Uuid>) {
        let profile = &player.gameprofile;
        let properties = profile.properties.load();
        let tab_list_name = player.get_tab_list_name();
        let actions = [
            PlayerAction::AddPlayer {
                name: &profile.name,
                properties: &properties,
            },
            PlayerAction::UpdateGameMode(VarInt(player.gamemode.load() as i32)),
            PlayerAction::UpdateListed(player.tab_list_listed.load(Ordering::Relaxed)),
            PlayerAction::UpdateLatency(VarInt(player.tab_list_latency.load(Ordering::Relaxed))),
            PlayerAction::UpdateDisplayName(tab_list_name.as_ref()),
            PlayerAction::UpdateListOrder(VarInt(player.tab_list_order.load(Ordering::Relaxed))),
            PlayerAction::UpdateHat(true),
        ];
        let entry = [pumpkin_protocol::java::client::play::Player {
            uuid: profile.id,
            actions: &actions,
        }];
        let java = CPlayerInfoUpdate::new(Self::TAB_LIST_ADD_FLAGS, &entry);
        if let Some(server) = self.server.upgrade() {
            let players = server.player_list();
            let recipients = players.iter().filter(|p| Some(p.gameprofile.id) != except);
            Self::broadcast_java_players(&java, recipients.clone());
            Self::send_bedrock_tab_list_visibility(&server, player, recipients);
        } else {
            Self::broadcast_editioned_to(
                &java,
                &player.bedrock_tab_list_update(),
                self.players
                    .load()
                    .iter()
                    .filter(|p| Some(p.gameprofile.id) != except),
            );
        }
    }

    pub(crate) fn has_player_visit(&self, player: &Arc<Player>, visit: u32) -> bool {
        player.world_visit() == visit
            && std::ptr::eq(player.world().as_ref(), self)
            && self
                .get_player_by_uuid(player.gameprofile.id)
                .is_some_and(|registered| Arc::ptr_eq(&registered, player))
    }

    pub(crate) fn track_player_visit(&self, player: &Arc<Player>, visit: u32) {
        // Removal drops the player from the list before taking the tracker entry.
        // Recheck under that entry so a late login cannot undo the removal.
        self.entity_tracker
            .add_entity_if(&(player.clone() as Arc<dyn EntityBase>), self, || {
                self.has_player_visit(player, visit)
            });
    }

    /// Starts tracking a player whose tab entry remains present during a dimension change.
    pub fn add_arriving_player(&self, player: &Arc<Player>) {
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);
    }

    pub(crate) fn broadcast_bedrock_tab_list_visibility(&self, player: &Player) {
        if let Some(server) = self.server.upgrade() {
            Self::send_bedrock_tab_list_visibility(&server, player, server.player_list().iter());
        } else {
            self.broadcast_bedrock_all(&player.bedrock_tab_list_update());
        }
    }

    fn send_bedrock_tab_list_visibility<'a>(
        server: &Server,
        player: &Player,
        recipients: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        let packet = player.bedrock_tab_list_update();
        for client in recipients.filter_map(|recipient| recipient.client.bedrock()) {
            Self::enqueue_bedrock_player_list_entry(server, client, player, &packet);
        }
    }

    /// Keep a login or transfer in the active world through registration.
    /// Bound reentry if an unload hook itself waits for player admission.
    pub(crate) async fn player_admission(&self) -> Option<tokio::sync::RwLockReadGuard<'_, bool>> {
        let open = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.transfers_open.read(),
        )
        .await
        .ok()?;
        (*open).then_some(open)
    }

    // A kick can be cancelled, so check the destination before detaching from the old world.
    pub(crate) async fn can_enter_chunk(&self, player: &Player, position: Vector3<f64>) -> bool {
        let chunk = BlockPos::floored_v(position).chunk_position();
        let needs_region = self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
            && self.regions().region_at(chunk).is_none();
        (!matches!(player.client.as_ref(), ClientPlatform::Java(_)) && !needs_region)
            || self
                .level
                .try_get_or_fetch_chunk(chunk, |_| ())
                .await
                .is_some()
    }

    /// Sends the centre chunk ahead of the teleport and records it as held.
    pub async fn send_center_chunk(&self, player: &Player) -> bool {
        let ClientPlatform::Java(java_client) = player.client.as_ref() else {
            return true;
        };
        let epoch = player.chunk_send_epoch.load(Ordering::Acquire);
        let center_chunk = player.get_entity().chunk_pos.load();
        let chunk = self
            .level
            .try_get_or_fetch_chunk(center_chunk, Arc::clone)
            .await;
        if player.chunk_send_epoch.load(Ordering::Acquire) != epoch
            || !std::ptr::eq(player.world().as_ref(), self)
        {
            return true;
        }
        let Some(chunk) = chunk else {
            player.kick(
                crate::net::DisconnectReason::Kicked,
                &TextComponent::text("Could not load the destination chunk."),
            );
            return false;
        };
        // A cancelled or deferred center send keeps the chunk pending. The batch path
        // fires `ChunkSend` again and parks the chunk for a later retry if cancelled there.
        // During a world transfer, a packet callback can need one of the
        // same regions. Let the regular chunk sender handle the center chunk
        // after the transfer releases them.
        if pumpkin_scheduler::RegionContext::current().is_none()
            && java_client
                .send_chunks_for_epoch(&[chunk], Some((player, epoch)))
                .await
                .sent
                .contains(&center_chunk)
        {
            let mut sender = player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A world change resets the sender under this lock, after bumping the epoch,
            // so the chunk of the old world is not recorded in the new world's sender
            if player.chunk_send_epoch.load(Ordering::Relaxed) == epoch {
                sender.mark_sent_out_of_band(center_chunk);
            }
        }
        true
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player: &Arc<Player>) {
        self.entity_tracker
            .pair_new_player_with_tracked_entities(player, self);
    }

    /// Detaches the player from this world. On disconnect, also removes their server-wide
    /// tab entry and fires the leave event. Transfers keep the entry.
    pub async fn remove_player(
        &self,
        player: &Arc<Player>,
        fire_event: bool,
    ) -> Option<Arc<Player>> {
        let (removed_player, left_credits) = {
            let _registration = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut removed = Self::take_from_list(&self.players, player);
            let left_credits = removed.is_none() && self.leave_credits(player);
            if left_credits {
                removed = Some(player.clone());
            }
            if let Some(player) = &removed {
                self.regions()
                    .remove_member(RegionMember::Player(player.entity_id()));
            }
            (removed, left_credits)
        };
        // Players watching the credits have already left the entity tracker.
        if !left_credits && let Some(ref player) = removed_player {
            self.entity_tracker
                .remove_entity(player.as_ref() as &dyn EntityBase, self);
            self.broadcast_editioned(
                &CRemoveEntities::new(&[player.entity_id().into()]),
                &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
            );
        }
        if let Some(ref player) = removed_player {
            if fire_event {
                self.broadcast_player_list_removal(player);
                let uuid = player.gameprofile.id;
                let msg_comp = TextComponent::translate_cross(
                    translation::java::MULTIPLAYER_PLAYER_LEFT,
                    translation::bedrock::MULTIPLAYER_PLAYER_LEFT,
                    [TextComponent::text(player.gameprofile.name.clone())],
                )
                .color_named(NamedColor::Yellow);
                let mut event = PlayerLeaveEvent::new(player.clone(), msg_comp);

                if let Some(server) = self.server.upgrade() {
                    event = server.plugin_manager.fire(&server, event).await;

                    let announced = player.client.java().is_some_and(|client| {
                        client.join_event.load() == crate::net::java::JoinEventState::Announced
                    });
                    if !event.cancelled && (!player.client.spawn_pending() || announced) {
                        for recipient in server
                            .player_list()
                            .iter()
                            .filter(|p| p.gameprofile.id != uuid)
                        {
                            recipient.send_system_message(&event.leave_message);
                        }
                        info!("{}", event.leave_message.to_pretty_console());
                    }
                }
            }
            self.update_sleeping_player_list();
        }
        removed_player
    }

    fn enqueue_java_player_list_snapshot(
        server: &Server,
        client: &JavaClient,
        players: &[Arc<Player>],
        allow_chat_reports: bool,
    ) {
        let mut data = Vec::with_capacity(players.len());
        for player in players {
            let properties = player.gameprofile.properties.load();
            let display_name = player.get_tab_list_name();
            let chat = allow_chat_reports.then(|| {
                let session = player
                    .chat_session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (session.session_id != Uuid::nil()
                    && !session.public_key.is_empty()
                    && !session.signature.is_empty())
                .then(|| InitChat {
                    session_id: session.session_id,
                    expires_at: session.expires_at,
                    public_key: session.public_key.clone(),
                    signature: session.signature.clone(),
                })
            });
            data.push((player, properties, display_name, chat));
        }
        // Login snapshots take these locks in UUID order and release them after enqueue.
        let mut subjects: Vec<_> = players.iter().collect();
        subjects.sort_unstable_by_key(|player| player.gameprofile.id);
        let _visibility: Vec<_> = subjects
            .iter()
            .map(|player| {
                player
                    .tab_list_visibility
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        let actions: Vec<_> = data
            .iter_mut()
            .map(|(player, properties, display_name, chat)| {
                let mut actions = vec![PlayerAction::AddPlayer {
                    name: &player.gameprofile.name,
                    properties,
                }];
                if let Some(chat) = chat.take() {
                    actions.push(PlayerAction::InitializeChat(chat));
                }
                actions.extend([
                    PlayerAction::UpdateGameMode(VarInt(player.gamemode.load() as i32)),
                    PlayerAction::UpdateListed(player.tab_list_listed.load(Ordering::Relaxed)),
                    PlayerAction::UpdateLatency(VarInt(
                        player.tab_list_latency.load(Ordering::Relaxed),
                    )),
                    PlayerAction::UpdateDisplayName(display_name.as_ref()),
                    PlayerAction::UpdateListOrder(VarInt(
                        player.tab_list_order.load(Ordering::Relaxed),
                    )),
                    PlayerAction::UpdateHat(true),
                ]);
                actions
            })
            .collect();

        let flags = if allow_chat_reports {
            Self::TAB_LIST_ADD_FLAGS | PlayerInfoFlags::INITIALIZE_CHAT.bits()
        } else {
            Self::TAB_LIST_ADD_FLAGS
        };

        let entries: Vec<_> = players
            .iter()
            .zip(&actions)
            .filter(|(player, _)| server.is_player_list_entry_current(player))
            .map(|(player, actions)| java::client::play::Player {
                uuid: player.gameprofile.id,
                actions,
            })
            .collect();
        if !entries.is_empty() {
            client.try_send_packet(&CPlayerInfoUpdate::new(flags, &entries));
        }
    }

    fn enqueue_bedrock_player_list_entry(
        server: &Server,
        client: &BedrockClient,
        player: &Player,
        packet: &CPlayerList,
    ) {
        let data = match client.serialize_packet(packet) {
            Ok(data) => data,
            Err(err) => {
                error!("Failed to serialize Bedrock player list entry: {err}");
                return;
            }
        };
        let id = player.gameprofile.id;
        client.try_enqueue_packet_data_filtering(
            data,
            |_| {
                let visibility = player
                    .tab_list_visibility
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let listed = player.tab_list_listed.load(Ordering::Relaxed);
                (listed == (packet.action == CPlayerList::ACTION_ADD)
                    && server.is_player_list_entry_current(player))
                .then_some(visibility)
            },
            |extra| entity_tracker::TrackedEntity::without_list_entry(extra, id, packet.action),
        );
    }

    pub(crate) fn broadcast_player_list_removal(&self, player: &Player) {
        let server = self.server.upgrade();
        {
            // Order removal against a login snapshot that is about to enqueue this entry.
            let _visibility = player
                .tab_list_visibility
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(server) = &server {
                server.forget_player(player);
            }
        }
        let ids = [player.gameprofile.id];
        let java = CRemovePlayerInfo::new(&ids);
        let bedrock = player.bedrock_player_list_removal();
        if let Some(server) = server {
            let recipients = server.player_list();
            if recipients
                .iter()
                .any(|recipient| recipient.gameprofile.id == ids[0])
            {
                return;
            }
            Self::broadcast_editioned_to(
                &java,
                &bedrock,
                recipients.iter().filter(|p| p.gameprofile.id != ids[0]),
            );
        } else {
            self.broadcast_packet_except_editioned(&ids, &java, &bedrock);
        }
    }

    fn take_from_list(list: &ArcSwap<Vec<Arc<Player>>>, player: &Player) -> Option<Arc<Player>> {
        let mut removed = None;
        list.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            // A retry after reconnect must only remove this exact session.
            removed = new_list
                .iter()
                .position(|p| std::ptr::eq(p.as_ref(), player))
                .map(|pos| new_list.remove(pos));
            new_list
        });
        removed
    }

    /// Vanilla `ServerPlayer.showEndCredits` -> `removePlayerImmediately`: the player
    /// leaves the level for the credits, but keeps its tab list entry. Returns false if
    /// it was not in this world.
    pub fn take_player_out_for_credits(&self, player: &Arc<Player>) -> bool {
        // Keep the region membership until the client ends the credits or disconnects.
        let player = {
            let _registration = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(player) = Self::take_from_list(&self.players, player) else {
                return false;
            };
            self.players_in_credits.rcu(|current_list| {
                let mut new_list = (**current_list).clone();
                new_list.push(player.clone());
                new_list
            });
            player
        };
        self.entity_tracker
            .remove_entity(player.as_ref() as &dyn EntityBase, self);
        self.broadcast_editioned(
            &CRemoveEntities::new(&[player.entity_id().into()]),
            &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
        );
        true
    }

    /// Puts a player watching the credits back into this world where it stands, when
    /// the credits did not take it elsewhere. Returns false if it was not watching them.
    pub fn bring_back_from_credits(&self, player: &Arc<Player>) -> bool {
        {
            let _registration = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.leave_credits(player) {
                return false;
            }
            self.players.rcu(|current_list| {
                let mut new_list = (**current_list).clone();
                new_list.push(player.clone());
                new_list
            })
        };
        self.add_arriving_player(player);
        // Leaving the level dropped every entity from its client.
        self.pair_new_player_with_tracked_entities(player);
        true
    }

    /// Takes `player` off the credits list; it no longer watches them.
    fn leave_credits(&self, player: &Player) -> bool {
        let left = Self::take_from_list(&self.players_in_credits, player).is_some();
        if left {
            player.won_game.store(false, Ordering::Relaxed);
        }
        left
    }

    /// The player with this UUID, in the level or watching the credits.
    pub fn get_online_player_by_uuid(&self, id: Uuid) -> Option<Arc<Player>> {
        self.get_player_by_uuid(id).or_else(|| {
            self.players_in_credits
                .load()
                .iter()
                .find(|player| player.gameprofile.id == id)
                .cloned()
        })
    }

    pub fn spawn_entity_non_save(&self, entity: Arc<dyn EntityBase>) {
        self.add_entity_silent(entity);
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
        self.entities.rcu(|current| {
            let mut next = (**current).clone();
            let (slots, mut spawned): (Vec<_>, Vec<_>) = current
                .iter()
                .enumerate()
                .filter_map(|(slot, entity)| {
                    let order = orders.get(&entity.get_entity().entity_id)?;
                    Some((slot, (*order, entity.clone())))
                })
                .unzip();
            spawned.sort_unstable_by_key(|(order, _)| *order);
            for (slot, (_, entity)) in slots.into_iter().zip(spawned) {
                next[slot] = entity;
            }
            next
        });
    }

    /// Adds the riders a mob queued while being finalized (vanilla `addFreshEntityWithPassengers`).
    fn add_pending_riders(&self, vehicle: &Arc<dyn EntityBase>) {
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
                self.add_entity_silent(own_vehicle.clone());
            }
            own_vehicle
                .get_entity()
                .add_passenger(own_vehicle.clone(), vehicle.clone());
            for rider in riders {
                rider.init_data_tracker();
                self.add_entity_silent(rider.clone());
                own_vehicle
                    .get_entity()
                    .add_passenger(own_vehicle.clone(), rider);
            }
        }
        for rider in mob.get_mob_entity().take_pending_riders() {
            rider.init_data_tracker();
            self.add_entity_silent(rider.clone());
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
        if self.entity_spawn_cancelled(entity.as_ref()) {
            return false;
        }
        entity.init_data_tracker();
        self.add_entity_with(entity, before_spawn, None)
    }

    /// Publishes a placed vehicle after its spawn veto and source commit.
    ///
    /// The commit must leave observers until after the vehicle is live.
    pub(crate) fn spawn_placed_vehicle<T>(
        self: &Arc<Self>,
        entity: &Arc<dyn EntityBase>,
        commit: impl FnOnce() -> Option<T>,
    ) -> Result<T, VehiclePlacementError> {
        if self.entity_spawn_cancelled(entity.as_ref()) {
            return Err(VehiclePlacementError::SpawnVetoed);
        }

        let base = entity.get_entity();
        let _pending_uuid = self
            .try_claim_entity_uuid(base.entity_uuid)
            .ok_or(VehiclePlacementError::UuidUnavailable)?;
        let committed = {
            let mut registrations = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if base.is_removed() || registrations.contains_key(&base.entity_uuid) {
                return Err(VehiclePlacementError::UuidUnavailable);
            }
            let committed = commit().ok_or(VehiclePlacementError::CommitRejected)?;
            registrations.insert(base.entity_uuid, base.entity_id);
            self.spawn_state.load().add_entity(self, entity.as_ref());
            // The next placement must see this hull in its clearance check.
            self.publish_live_entity(entity);
            committed
        };
        // Initial metadata dispatch can reenter the world and remove the live entity.
        entity.init_data_tracker();
        self.entity_tracker.add_entity(entity, self);
        Ok(committed)
    }

    fn entity_spawn_cancelled(self: &Arc<Self>, entity: &dyn EntityBase) -> bool {
        self.cancelled_by_plugin(|| {
            let entity = entity.get_entity();
            crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent::new(
                entity.entity_id,
                entity.entity_type.id.to_string(),
                entity.pos.load(),
                self.clone(),
            )
        })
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
        self.spawn_creature_with(entity, reason, player, || true)
    }

    /// Commit the source only after both cancellable spawn events have passed.
    pub(crate) fn spawn_creature_with(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        reason: crate::plugin::api::events::entity::creature_spawn::CreatureSpawnReason,
        player: Option<Arc<Player>>,
        before_spawn: impl FnOnce() -> bool,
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
        self.spawn_entity_with(entity, before_spawn)
    }

    pub(crate) fn try_vehicle_publication(
        &self,
    ) -> std::io::Result<tokio::sync::MutexGuard<'_, ()>> {
        self.dimension_data_save_lock.try_lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::WouldBlock, "Dimension save in progress")
        })
    }

    pub(crate) async fn prune_vehicle_records(
        &self,
        pos: Vector2<i32>,
        ids: &[Uuid],
    ) -> std::io::Result<()> {
        let _guard = self.try_vehicle_publication()?;
        self.prune_vehicle_records_locked(pos, ids).await
    }

    async fn prune_stale_vehicles(
        &self,
        server: &crate::server::Server,
        stale: FxHashMap<(std::path::PathBuf, Vector2<i32>), Vec<Uuid>>,
    ) -> Result<(), String> {
        let worlds = server.worlds.load_full();
        for ((folder, pos), ids) in stale {
            if folder == self.level.level_folder.dim_folder {
                self.prune_vehicle_records_locked(pos, &ids).await
            } else if let Some(source) = worlds
                .iter()
                .find(|world| world.level.level_folder.dim_folder == folder)
            {
                source.prune_vehicle_records(pos, &ids).await
            } else {
                return Err("Previous vehicle dimension unavailable".into());
            }
            .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    async fn prune_vehicle_records_locked(
        &self,
        pos: Vector2<i32>,
        ids: &[Uuid],
    ) -> std::io::Result<()> {
        // A cross-dimension cleanup can wait behind a return and unload.
        // Recheck the dormant location under the source dimension's lock.
        let server = self.server.upgrade();
        if ids.iter().any(|id| {
            server
                .as_ref()
                .is_some_and(|server| server.player_data_storage.dormant_at(self, *id, pos))
                || self
                    .get_entity_by_uuid(*id)
                    .is_some_and(|entity| saved_chunk_pos(entity.as_ref()) == pos)
        }) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Vehicle returned during checkpoint",
            ));
        }
        let remaining = std::sync::OnceLock::new();
        self.level
            .checkpoint_vehicle(pos, |records| {
                crate::data::player_server::filter_vehicle_records(records, |uuid| {
                    !ids.contains(&uuid)
                });
                let mut present = Vec::new();
                for record in records {
                    crate::data::player_server::vehicle_ids(record, &mut present);
                }
                remaining.get_or_init(|| present);
            })
            .await
            .map_err(std::io::Error::other)?;
        if let Some(server) = server {
            server.player_data_storage.retire_pruned_sources(
                self,
                pos,
                ids,
                remaining
                    .get()
                    .ok_or_else(|| std::io::Error::other("Missing vehicle snapshot"))?,
            )?;
        }
        Ok(())
    }

    /// Before a player-only checkpoint drops a previously saved tree, make
    /// its live replacement recoverable even if a world save omitted it.
    pub(crate) async fn checkpoint_dismount(
        &self,
        ids: &[Uuid],
        player: Option<Uuid>,
        cargo: &mut Vec<(PassengerTree, NbtCompound)>,
    ) -> Result<FxHashMap<Uuid, (Vector2<i32>, Uuid)>, String> {
        let _guard = self
            .dimension_data_save_lock
            .try_lock()
            .map_err(|_| "Dimension save in progress")?;
        let entities = self.entities.load_full();
        let live: Vec<_> = ids
            .iter()
            .filter_map(|id| self.entity_index.by_uuid(&entities, *id))
            .map(|vehicle| (saved_chunk_pos(vehicle.as_ref()), vehicle))
            .collect();
        // This is a player save. Replacing an entire chunk here would also
        // commit one side of unrelated moves across the chunk boundary.
        let mut roots = FxHashMap::default();
        for (_, vehicle) in &live {
            let mut root = vehicle.clone();
            while let Some(parent) = saving_vehicle(root.as_ref()) {
                root = parent;
            }
            roots.insert(root.get_entity().entity_uuid, root);
        }
        let positions = live.iter().map(|(pos, _)| *pos).collect();
        let roots: Vec<_> = roots.into_values().collect();
        // A partial merge can checkpoint surviving passengers alongside
        // unspawned drops. A scatter in progress still invalidates the capture.
        self.begin_cargo_capture_if(|scope| !matches!(scope, CargoScope::PendingDrop(_)));
        let (groups, busy) =
            self.capture_entity_chunks(&roots, &FxHashSet::default(), Some(&positions), false);
        if !busy.is_empty() {
            return Err("Vehicle cargo busy during dismount save".into());
        }
        let mut captured = FxHashMap::default();
        let mut written = FxHashMap::default();
        for (pos, trees) in &groups {
            let mut members = FxHashSet::default();
            for (tree, _) in trees {
                tree.visit_uuids(&mut |id| {
                    members.insert(id);
                    written.insert(id, (*pos, tree.entity.get_entity().entity_uuid));
                });
            }
            captured.insert(*pos, members);
        }
        for (pos, vehicle) in live {
            if saved_chunk_pos(vehicle.as_ref()) != pos {
                return Err("Vehicle moved during save".into());
            }
            if !captured
                .get(&pos)
                .is_some_and(|members| members.contains(&vehicle.get_entity().entity_uuid))
            {
                return Err("Incomplete vehicle checkpoint".into());
            }
        }
        if let Some(server) = self.server.upgrade() {
            for (pos, trees) in &groups {
                for (tree, _) in trees {
                    tree.track_vehicle(&server.player_data_storage);
                }
                if let Some(player) = player {
                    server
                        .player_data_storage
                        .remember_members(player, &captured[pos]);
                }
            }
        }
        #[cfg(test)]
        if let Some(hook) = self.before_checkpoint_flush.lock().unwrap().take() {
            hook();
        }
        // Dormant nodes have no live root to capture. Flush their queued
        // records before merging live trees into the persisted chunks.
        self.level
            .sync_entity_snapshots(&[])
            .await
            .map_err(|error| error.to_string())?;
        for (pos, trees) in groups {
            self.checkpoint_dismount_chunk(player, pos, &captured[&pos], &trees)
                .await?;
            cargo.extend(trees);
            #[cfg(test)]
            if self
                .fail_checkpoint_after_write
                .swap(false, Ordering::AcqRel)
            {
                return Err("Injected checkpoint failure after visible write".into());
            }
        }
        Ok(written)
    }

    async fn checkpoint_dismount_chunk(
        &self,
        player: Option<Uuid>,
        pos: Vector2<i32>,
        members: &FxHashSet<Uuid>,
        trees: &[(PassengerTree, NbtCompound)],
    ) -> Result<(), String> {
        let result = self
            .level
            .checkpoint_vehicle(pos, |records| {
                // A failed read cannot publish a copy. Once merging starts the
                // write can become visible even if the final sync fails.
                if let Some(server) = self.server.upgrade() {
                    server.player_data_storage.remember_checkpoint(
                        self,
                        pos,
                        &members.iter().copied().collect::<Vec<_>>(),
                    );
                }
                crate::data::player_server::filter_vehicle_records(records, |id| {
                    !members.contains(&id)
                });
                records.extend(trees.iter().map(|(_, record)| record.clone()));
            })
            .await;
        if let Err(error) = result {
            let Some(player) = player.filter(|_| error.is_invalid_chunk_data()) else {
                return Err(error.to_string());
            };
            let server = self.server.upgrade().ok_or("Missing vehicle server")?;
            server
                .player_data_storage
                .archive_dismount(player, trees)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    async fn reject_vehicle(
        &self,
        player: &Player,
        storage: &crate::data::player_server::ServerPlayerData,
        ids: &[Uuid],
    ) -> Result<(), String> {
        let sources = storage.handback_sources(player.gameprofile.id, ids, None)?;
        let archive = storage
            .prepare_rejection(player.gameprofile.id)
            .map_err(|error| error.to_string())?;
        if !sources.is_empty() {
            let server = self.server.upgrade().ok_or("Missing vehicle server")?;
            let _guard = self
                .dimension_data_save_lock
                .try_lock()
                .map_err(|_| "Vehicle save in progress")?;
            self.prune_stale_vehicles(&server, sources).await?;
        }
        archive().map_err(|error| error.to_string())?;
        storage
            .return_vehicle(player, None, ids)
            .map_err(|error| error.to_string())
    }

    fn vehicle_registered(&self, ids: &[Uuid]) -> bool {
        let registered = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ids.iter().any(|id| registered.contains_key(id))
    }

    /// Before admission, transfer an embedded tree back to world storage.
    /// No entity is exposed to gameplay until the replacement is recoverable.
    pub(crate) async fn hand_back_vehicle(
        self: &Arc<Self>,
        player: &Player,
        storage: &crate::data::player_server::ServerPlayerData,
    ) -> Result<(), String> {
        use crate::data::player_server::{filter_vehicle_records, vehicle_ids};
        let Some((attach, tree)) = player.embedded_vehicle() else {
            return Ok(());
        };
        let mut ids = Vec::new();
        vehicle_ids(&tree, &mut ids);
        let reject = || Box::pin(self.reject_vehicle(player, storage, &ids));
        // Java leaves the player on foot if addWithUUID rejects an import.
        // Preserve the source without disturbing the current world's claim.
        let mut unique = FxHashSet::default();
        if !ids.iter().all(|id| unique.insert(*id))
            || storage
                .check_vehicle_owner(player.gameprofile.id, &ids)
                .is_err()
        {
            return reject().await;
        }
        let Some(attach) = attach else {
            return reject().await;
        };
        let Some(root) = load_entity_from_nbt(&tree, player.position(), self) else {
            return reject().await;
        };
        let nodes = self_and_passengers(&root);
        if !PassengerTree::capture(root.clone()).matches(&tree)
            || !ids.contains(&attach)
            || nodes
                .iter()
                .any(|node| node.get_player().is_some() || node.get_entity().is_removed())
        {
            return reject().await;
        }
        // Imports share the server-wide owner index. Reserve the complete
        // graph in every loaded dimension before inspecting registrations.
        let server = self.server.upgrade().ok_or("Missing vehicle server")?;
        let worlds = server.worlds.load_full();
        let mut pending = Vec::new();
        for world in worlds.iter() {
            for id in &ids {
                pending.push(
                    world
                        .try_claim_entity_uuid(*id)
                        .ok_or("Vehicle UUID already pending")?,
                );
            }
            if !Arc::ptr_eq(world, self)
                && ids.iter().any(|id| world.get_entity_by_uuid(*id).is_some())
            {
                return reject().await;
            }
        }
        if storage
            .check_vehicle_owner(player.gameprofile.id, &ids)
            .is_err()
        {
            return reject().await;
        }
        let save = self.dimension_data_save_lock.lock().await;
        if self.vehicle_registered(&ids) {
            drop(save);
            return reject().await;
        }
        Self::init_returned_vehicle(&nodes);
        storage
            .claim_import(player.gameprofile.id, &ids)
            .map_err(|error| error.to_string())?;
        let pos = root.get_entity().chunk_pos.load();
        let checkpoint = (self.level.level_folder.dim_folder.clone(), pos);
        let stale = storage.handback_sources(player.gameprofile.id, &ids, Some(&checkpoint))?;
        if let Err(error) = self
            .level
            .checkpoint_vehicle(pos, |records| {
                filter_vehicle_records(records, |id| !ids.contains(&id));
                records.push((*tree).clone());
            })
            .await
        {
            if error.is_invalid_chunk_data() {
                drop(save);
                return reject().await;
            }
            return Err(error.to_string());
        }
        storage.remember_checkpoint(self, pos, &ids);
        self.prune_stale_vehicles(&server, stale).await?;
        storage
            .return_vehicle(player, Some((attach, checkpoint)), &ids)
            .map_err(|error| error.to_string())?;
        self.register_returned_vehicle(&nodes);
        drop(save);
        drop(pending);
        for node in nodes {
            self.entity_tracker.add_entity(&node, self);
            self.record_tick_spawn(node.get_entity().entity_id);
        }
        Ok(())
    }

    fn init_returned_vehicle(nodes: &[Arc<dyn EntityBase>]) {
        for node in nodes {
            match node.get_mob() {
                Some(mob) => mob.mob_init_data_tracker(),
                None => node.init_data_tracker(),
            }
        }
    }

    fn register_returned_vehicle(&self, nodes: &[Arc<dyn EntityBase>]) {
        let mut registered = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for node in nodes {
            let base = node.get_entity();
            self.register_region_member(base);
            registered.insert(base.entity_uuid, base.entity_id);
            self.spawn_state.load().add_entity(self, node.as_ref());
        }
        self.entities.rcu(|current| {
            let mut next = (**current).clone();
            next.extend(nodes.iter().cloned());
            next
        });
    }

    pub fn add_entity_silent(&self, entity: Arc<dyn EntityBase>) -> bool {
        self.add_entity_with(entity, || true, None)
    }

    #[expect(clippy::needless_pass_by_value)]
    fn add_entity_with(
        &self,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
        spawning: Option<&SpawnState>,
    ) -> bool {
        let base = entity.get_entity();
        // Prevent reentrant or concurrent same-UUID spawns through tracking and rider registration.
        // The live registration map below rejects sequential duplicates.
        let Some(_pending_uuid) = self.try_claim_entity_uuid(base.entity_uuid) else {
            return false;
        };
        // The summon callback can run neighbor updates and plugins. Reject duplicates
        // before consuming blocks and release the registration lock before the callback.
        if base.is_removed()
            || self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&base.entity_uuid)
        {
            return false;
        }
        if !before_spawn() {
            return false;
        }
        self.publish_reserved_entity(&entity, spawning)
    }

    /// Keep imports and ordinary spawns from taking the destination UUID
    /// between validating a carrier and publishing its replacement.
    pub(crate) fn reserve_vehicle_transfer(&self, id: Uuid) -> Option<VehicleReservation<'_>> {
        let reservation = self.try_claim_entity_uuid(id)?;
        if self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&id)
        {
            return None;
        }
        Some(VehicleReservation {
            world: self,
            id,
            _reservation: reservation,
        })
    }

    fn publish_reserved_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
    ) -> bool {
        if !self.register_entity(entity, spawning) {
            return false;
        }
        self.entity_tracker.add_entity(entity, self);
        if !entity.get_entity().is_removed() {
            self.add_pending_riders(entity);
        }
        true
    }

    fn register_entity(&self, entity: &Arc<dyn EntityBase>, spawning: Option<&SpawnState>) -> bool {
        let base = entity.get_entity();
        let state = self.spawn_state.load_full();
        state.add_entity(self, entity.as_ref());
        let mut registrations = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if base.is_removed() || registrations.contains_key(&base.entity_uuid) {
            drop(registrations);
            state.remove_entity(self, entity.as_ref());
            return false;
        }
        // A recount can replace the state during the first count.
        let registered = self.spawn_state.load_full();
        if !Arc::ptr_eq(&state, &registered) {
            registered.add_entity(self, entity.as_ref());
        }
        registrations.insert(base.entity_uuid, base.entity_id);
        self.publish_live_entity(entity);
        drop(registrations);
        // Delayed regional passes still consult their original caps.
        if let Some(spawning) = spawning
            && !std::ptr::eq(spawning, state.as_ref())
            && !std::ptr::eq(spawning, registered.as_ref())
        {
            spawning.add_entity(self, entity.as_ref());
        }
        true
    }

    fn try_claim_entity_uuid(
        &self,
        uuid: Uuid,
    ) -> Option<entities::entity_index::PendingUuidGuard<'_>> {
        // The registration map covers live non-player entities through their removal.
        self.entity_index.try_claim_entity_uuid(uuid, || {
            self.players
                .load()
                .iter()
                .any(|player| player.get_entity().entity_uuid == uuid)
        })
    }

    fn publish_live_entity(&self, entity: &Arc<dyn EntityBase>) {
        self.register_region_member(entity.get_entity());
        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.push(entity.clone());
            new_entities
        });
        self.record_tick_spawn(entity.get_entity().entity_id);
    }

    fn register_region_member(&self, base: &Entity) {
        self.regions()
            .add_member(base.region_member(), || base.chunk_pos.load());
    }

    pub fn remove_entity(&self, entity: &dyn EntityBase) {
        self.discard_entity(entity);
    }

    /// Returns whether this call claimed the entity's removal.
    pub(crate) fn discard_entity(&self, entity: &dyn EntityBase) -> bool {
        self.remove_entity_with_reason(entity, RemovalReason::Discarded)
    }

    pub(crate) fn unload_player_vehicle(&self, entity: &dyn EntityBase) {
        self.remove_entity_with_reason(entity, RemovalReason::UnloadedWithPlayer);
    }

    pub(crate) fn remove_entity_with_reason(
        &self,
        entity: &dyn EntityBase,
        reason: RemovalReason,
    ) -> bool {
        // Vehicle damage can pass the bare Entity, which has no inventory hooks.
        // Reserve the registered carrier's drops before publishing removal.
        let base = entity.get_entity();
        let _claim = (reason.should_destroy()
            && base.is_boat_or_minecart()
            && (entity.has_container_inventory()
                || self
                    .get_entity_by_id(base.entity_id)
                    .is_some_and(|carrier| carrier.has_container_inventory())))
        .then(|| self.claim_vehicle_drop(base.chunk_pos.load()));
        if !self.claim_removal(entity, reason) {
            return false;
        }
        self.finish_removal(entity, reason);
        true
    }

    /// Dimension transfer tears down the old registration after dismounting
    /// its passengers. Serialize the initial claim with group removal too.
    pub(crate) fn claim_dimension_transfer(&self, entity: &Entity) -> bool {
        let registrations = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registrations.get(&entity.entity_uuid) == Some(&entity.entity_id)
            && entity
                .removal_reason
                .compare_exchange(None, Some(RemovalReason::ChangedDimension))
                .is_ok()
    }

    /// Validate the complete tree before publishing any removal. Registered
    /// non-player entities claim removal under this lock, including transfers.
    #[cfg(test)]
    pub(crate) fn claim_vehicle_removal(&self, nodes: &[Arc<dyn EntityBase>]) -> bool {
        self.claim_vehicle_removal_if(nodes, || true)
    }

    pub(crate) fn claim_vehicle_removal_if(
        &self,
        nodes: &[Arc<dyn EntityBase>],
        publish: impl FnOnce() -> bool,
    ) -> bool {
        // A lookup can rebuild the complete spatial index. Do it before
        // locking registrations, then validate the same registry snapshot.
        let registrations = loop {
            let live = self.entities.load_full();
            if nodes.iter().any(|node| {
                self.entity_index
                    .by_id(&live, node.get_entity().entity_id)
                    .is_none_or(|registered| !Arc::ptr_eq(&registered, node))
            }) {
                return false;
            }
            let registrations = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if Arc::ptr_eq(&live, &self.entities.load()) {
                break registrations;
            }
        };
        if nodes.iter().any(|node| {
            let entity = node.get_entity();
            entity.is_removed() || registrations.get(&entity.entity_uuid) != Some(&entity.entity_id)
        }) {
            return false;
        }
        if !publish() {
            return false;
        }
        for node in nodes {
            node.get_entity()
                .removal_reason
                .store(Some(RemovalReason::UnloadedWithPlayer));
        }
        true
    }

    pub(crate) fn claim_removal(&self, entity: &dyn EntityBase, reason: RemovalReason) -> bool {
        let _registrations = self
            .entity_registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entity
            .get_entity()
            .removal_reason
            .compare_exchange(None, Some(reason))
            .is_ok()
    }

    pub(crate) fn finish_removal(&self, entity: &dyn EntityBase, reason: RemovalReason) {
        let registered = self.get_entity_by_id(entity.get_entity().entity_id);
        let entity = registered.as_deref().unwrap_or(entity);
        let base_entity = entity.get_entity();
        if reason.should_destroy()
            && let Some(server) = self.server.upgrade()
        {
            server
                .player_data_storage
                .record_destruction(self, base_entity);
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
            base_entity.remove_passenger_after_vehicle_removal(passenger.get_entity().entity_id);
        }

        self.unregister_entity(entity);
        if reason.should_destroy() && entity.get_player().is_none() {
            let name = entity.get_scoreboard_name();
            self.scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entity_removed(self, &name);
        }
    }

    pub(crate) fn unregister_entity(&self, entity: &dyn EntityBase) {
        let base_entity = entity.get_entity();
        self.entity_tracker.remove_entity(entity, self);
        let state = {
            let mut registrations = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.entities.rcu(|current_entities| {
                let mut new_entities = (**current_entities).clone();
                new_entities.retain(|e| e.get_entity().entity_id != base_entity.entity_id);
                new_entities
            });
            self.regions().remove_member(base_entity.region_member());
            (registrations.get(&base_entity.entity_uuid) == Some(&base_entity.entity_id)).then(
                || {
                    registrations.remove(&base_entity.entity_uuid);
                    self.spawn_state.load_full()
                },
            )
        };
        // Debit the same roster the recount saw, even if a callback delayed removal.
        if let Some(state) = state {
            state.remove_entity(self, entity);
        }
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().finish_removal(mob);
        }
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

    fn extend_rejected_unloads(
        &self,
        snapshots: &EntitySnapshots,
        rejected: &mut FxHashSet<Vector2<i32>>,
    ) {
        // A late inventory handle can invalidate a previously complete
        // destination. Keep the linked sources live before retiring any node.
        if !rejected.is_empty()
            && let Some(server) = self.server.upgrade()
        {
            let mut captured = Vec::new();
            for (&pos, trees) in snapshots {
                for (tree, _) in trees {
                    tree.visit_uuids(&mut |id| captured.push((id, pos)));
                }
            }
            server
                .player_data_storage
                .extend_busy_chunks(self, &captured, rejected);
        }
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

    fn detach_saved_entities(&self, snapshots: &mut EntitySnapshots) -> Vec<Arc<dyn EntityBase>> {
        let mut entities_to_remove = Vec::new();
        {
            let _riding = self
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut registrations = self
                .entity_registrations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Do not hand a stale snapshot to storage after a transfer, a
            // concurrent unload, or a new inventory handle acquired mid-save.
            let live = self.entities.load();
            let mut root_counts = FxHashMap::<_, usize>::default();
            for entity in live.iter() {
                let base = entity.get_entity();
                let pos = base.chunk_pos.load();
                if snapshots.contains_key(&pos)
                    && !base.is_removed()
                    && !is_saved_as_passenger(entity.as_ref())
                {
                    *root_counts.entry(pos).or_default() += 1;
                }
            }
            let mut retiring = FxHashSet::default();
            let mut rejected = FxHashSet::default();
            let mut ready = Vec::new();
            for (&pos, trees) in snapshots.iter() {
                let staged = (|| {
                    // Check arrivals too, especially when an empty snapshot would
                    // otherwise replace a newly occupied chunk's records.
                    if root_counts.get(&pos).copied().unwrap_or_default() != trees.len() {
                        return None;
                    }
                    let mut nodes = Vec::new();
                    let mut cargo = Vec::new();
                    for (root, record) in trees {
                        if is_saved_as_passenger(root.entity.as_ref())
                            || root.entity.get_entity().chunk_pos.load() != pos
                            || !root.collect_attached_instances(&mut nodes)
                            || root.lock_cargo(record, &mut cargo).is_none()
                        {
                            return None;
                        }
                    }
                    if nodes.iter().any(|node| {
                        let entity = node.get_entity();
                        // Without a UUID reservation the exact instance must still be live.
                        entity.is_removed()
                            || entity.transfer_pins.load(Ordering::Acquire) != 0
                            || registrations.get(&entity.entity_uuid).map_or_else(
                                || !live.iter().any(|other| Arc::ptr_eq(other, node)),
                                |id| *id != entity.entity_id,
                            )
                    }) {
                        return None;
                    }
                    Some((nodes, cargo))
                })();
                if let Some((nodes, cargo)) = staged {
                    ready.push((pos, nodes, cargo));
                } else {
                    rejected.insert(pos);
                }
            }
            self.extend_rejected_unloads(snapshots, &mut rejected);
            let chunks = snapshots
                .keys()
                .copied()
                .filter(|pos| !rejected.contains(pos))
                .collect();
            let selected: Vec<_> = ready
                .iter()
                .filter(|(pos, _, _)| !rejected.contains(pos))
                .flat_map(|(pos, nodes, _)| nodes.iter().map(move |node| (*pos, node.clone())))
                .collect();
            if !self
                .generated_spawns
                .can_detach(snapshots, &chunks, &selected)
            {
                drop(ready);
                snapshots.clear();
                return entities_to_remove;
            }
            for (pos, nodes, cargo) in ready {
                if rejected.contains(&pos) {
                    continue;
                }
                for node in nodes {
                    let base = node.get_entity();
                    // Claim the carrier before the chunk write can yield. A retained
                    // reference must not turn a saved hull or mount into drops.
                    if base.is_boat_or_minecart()
                        || crate::entity::carries_mount_equipment(node.as_ref())
                    {
                        base.removal_reason
                            .store(Some(RemovalReason::UnloadedToChunk));
                    }
                    retiring.insert(base.entity_id);
                    entities_to_remove.push(node);
                }
                for inventory in cargo {
                    inventory.retire();
                }
            }
            snapshots.retain(|pos, _| !rejected.contains(pos));
            if retiring.is_empty() {
                return entities_to_remove;
            }
            self.entities.rcu(|entities| {
                let mut remaining = (**entities).clone();
                remaining.retain(|entity| !retiring.contains(&entity.get_entity().entity_id));
                remaining
            });
            for entity in &entities_to_remove {
                self.regions()
                    .remove_member(entity.get_entity().region_member());
                if registrations
                    .remove(&entity.get_entity().entity_uuid)
                    .is_some()
                {
                    self.spawn_state.load().remove_entity(self, entity.as_ref());
                }
            }
        }

        entities_to_remove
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
        self.begin_cargo_capture();
        let (mut snapshots, _) = self.capture_entity_chunks(
            &self.entities.load_full(),
            &chunks_set,
            Some(&chunks_set),
            true,
        );
        let destinations = self
            .prepare_entity_destinations(&mut snapshots, &mut FxHashSet::default())
            .await;
        let entities_to_remove = self.detach_saved_entities(&mut snapshots);
        #[cfg(test)]
        if let Some(hook) = self.after_entity_detach.lock().unwrap().take() {
            hook();
        }
        self.finish_entity_unload(
            save_guard,
            destinations,
            &chunks_set,
            snapshots,
            guards,
            entities_to_remove,
        )
        .await;
    }

    async fn finish_entity_unload(
        self: &Arc<Self>,
        save_guard: tokio::sync::MutexGuard<'_, ()>,
        destinations: PreparedEntities<'_>,
        chunks_set: &FxHashSet<Vector2<i32>>,
        snapshots: EntitySnapshots,
        guards: Arc<[tokio::sync::OwnedMutexGuard<()>]>,
        entities_to_remove: Vec<Arc<dyn EntityBase>>,
    ) {
        let unloaded: Vec<_> = snapshots.keys().copied().collect();
        self.save_entities_by_chunk(destinations, snapshots, chunks_set, true);
        self.generated_spawns
            .forget_unloaded(&unloaded.iter().copied().collect());
        drop(guards);
        for entity in entities_to_remove {
            let base = entity.get_entity();
            if base.removal_reason.load() == Some(RemovalReason::UnloadedToChunk)
                || base
                    .removal_reason
                    .compare_exchange(None, Some(RemovalReason::UnloadedToChunk))
                    .is_ok()
            {
                base.removed.store(true, Ordering::Release);
            }
            self.entity_tracker.remove_entity(entity.as_ref(), self);
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().finish_removal(mob);
            }
        }

        if let Some(server) = self.server.upgrade() {
            let stale = server
                .player_data_storage
                .stale_after_unload(self, &unloaded);
            if !stale.is_empty() {
                if let Err(error) = self.level.sync_entity_snapshots(&unloaded).await {
                    warn!("Keeping previous vehicle records after unload write failed: {error}");
                } else if let Err(error) = self.prune_stale_vehicles(&server, stale).await {
                    warn!("Deferring vehicle cleanup after unload: {error}");
                }
            }
        }
        drop(save_guard);

        for chunk_pos in &unloaded {
            // A watcher may have activated the chunk while its entities were being saved.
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

    pub(crate) fn set_block_breaking(
        &self,
        from: &Entity,
        location: BlockPos,
        progress: BlockBreakingProgress,
    ) {
        let chunk_pos = location.chunk_position(); // pumpkin's BlockPos already has this method
        let (stage, bedrock_event) = match progress {
            BlockBreakingProgress::Start { stage, speed } => (
                stage,
                Some((
                    LevelEvent::BlockStartBreak,
                    bedrock_block_breaking_rate(speed),
                )),
            ),
            BlockBreakingProgress::Update { stage, speed } => (
                stage,
                speed.map(|speed| {
                    (
                        LevelEvent::BlockUpdateBreak,
                        bedrock_block_breaking_rate(speed),
                    )
                }),
            ),
            BlockBreakingProgress::Stop => (-1, Some((LevelEvent::BlockStopBreak, 0))),
        };
        let je_packet = CSetBlockDestroyStage::new(from.entity_id.into(), location, stage as i8);

        if let Some((event_id, data)) = bedrock_event {
            let be_packet = CLevelEvent {
                event_id: VarInt(event_id as i32),
                position: Vector3::new(
                    location.0.x as f32,
                    location.0.y as f32,
                    location.0.z as f32,
                ),
                data: VarInt(data),
            };

            if let Some(player) = self.get_player_by_uuid(from.entity_uuid)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(packet_data) = client.serialize_packet(&be_packet)
            {
                client.try_enqueue_packet(packet_data);
            }

            self.broadcast_to_chunk_except_editioned(
                chunk_pos,
                &[from.entity_uuid],
                &je_packet,
                &be_packet,
            );
        } else {
            self.broadcast_to_chunk_except(chunk_pos, &[from.entity_uuid], &je_packet);
        }
    }

    pub fn set_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        if !self.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }
        let replaced_block_state_id = self
            .write_block_state_if(position, block_state_id, |_| true)
            .unwrap_or(BlockChange {
                previous: Block::AIR.default_state.id,
                outgoing_entity: None,
            });
        self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags)
    }

    /// Defers block entity removal and shape updates until every summon cell is cleared.
    pub(crate) fn clear_summon_blocks(
        self: &Arc<Self>,
        cells: &[(BlockPos, BlockStateId)],
    ) -> bool {
        // Competing summons must claim the same solid cell first, regardless of orientation.
        let mut ordered = cells.to_vec();
        ordered.sort_unstable_by_key(|(pos, _)| (pos.0.x, pos.0.y, pos.0.z));
        let air = BlockStateId::AIR;
        let mut changes: Vec<(BlockPos, BlockChange)> = Vec::with_capacity(ordered.len());
        for (pos, expected) in ordered {
            let Some(change) = self.write_block_state_if(&pos, air, |state| state == expected)
            else {
                // No callbacks have run. Leave any intervening placement alone.
                for (pos, change) in changes {
                    self.write_block_state_if(&pos, change.previous, |state| state == air);
                }
                return false;
            };
            changes.push((pos, change));
        }
        // A shape update can run plugins that place a new block entity in a cleared cell.
        let flags = BlockFlags::NOTIFY_LISTENERS;
        for (pos, change) in changes {
            self.on_block_state_set(&pos, change, air, flags | BlockFlags::UPDATE_KNOWN_SHAPE);
        }
        for &(pos, previous) in cells {
            if previous != air && self.get_block_state_id_if_loaded(&pos) == Some(air) {
                self.update_block_neighbors(&pos, previous, air, flags);
            }
        }
        true
    }

    /// `set_block_state`, but only when `condition` accepts the current state. The check and
    /// the write are atomic, so a block another task placed in between is never overwritten.
    /// Returns the replaced state, or `None` when nothing was written.
    pub fn set_block_state_if(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        let replaced_block_state_id =
            self.write_block_state_if(position, block_state_id, condition)?;
        Some(self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags))
    }

    /// Replaces the moving block at `position` with the state from `final_state` and removes its
    /// block entity in the same chunk access. If the chunk unloads first, both stay saved and
    /// the move finishes after the reload. Returns whether the block was replaced.
    pub(crate) fn finish_moving_block(
        self: &Arc<Self>,
        position: &BlockPos,
        flags: BlockFlags,
        final_state: impl FnOnce() -> BlockStateId,
    ) -> bool {
        let is_moving = |id: BlockStateId| id.to_block() == &Block::MOVING_PISTON;
        let Some(current) = self.get_block_state_id_if_loaded(position) else {
            return false;
        };
        let state = is_moving(current).then(final_state);
        // Only a broken save moves a moving block. Without a block change the write below
        // would keep its entity.
        if state.is_none_or(is_moving) {
            self.remove_block_entity(position);
        }
        let Some(state) = state else {
            return false;
        };
        self.set_block_state_if(position, state, flags, is_moving)
            .is_some()
    }

    /// Writes the state into the loaded chunk
    fn write_block_state_if(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
    ) -> Option<BlockChange> {
        self.write_block_state_checked(position, block_state_id, condition, |_| true)
    }

    fn write_block_state_checked(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl FnOnce(BlockStateId) -> bool,
        matches_heart: impl Fn(Option<&Arc<dyn BlockEntity>>) -> bool,
    ) -> Option<BlockChange> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let mut outgoing_entity = None;
                let replaced_block_state_id = chunk.set_block_absolute_y_if(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                    block_state_id,
                    |old| {
                        if !condition(old) {
                            return false;
                        }
                        let old_block = old.to_block();
                        let new_block = block_state_id.to_block();
                        // A later placement can install another entity of the same type
                        // before the callbacks run. Claim the outgoing one with the write.
                        if old_block != new_block
                            && detach_before_callbacks(old_block, new_block)
                            && !self
                                .block_registry
                                .get_pumpkin_block(new_block.id)
                                .is_some_and(|block| {
                                    block.should_changed_state_keep_block_entity(old_block)
                                })
                        {
                            let mut pending = chunk
                                .pending_block_entities
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let mut live = self.block_entities.get_mut(&chunk_coordinate);
                            if !matches_heart(
                                live.as_ref().and_then(|entities| entities.get(position)),
                            ) {
                                return false;
                            }
                            let saved = pending.remove(position);
                            let removed =
                                live.as_mut().and_then(|entities| entities.remove(position));
                            if let Some(ref entity) = removed
                                && entity.is_ticking()
                            {
                                self.untrack_ticking_block_entity(chunk_coordinate, position);
                            }
                            drop(live);
                            if removed.is_some() {
                                self.block_entities
                                    .remove_if(&chunk_coordinate, |_, entities| {
                                        entities.is_empty()
                                    });
                            }
                            outgoing_entity =
                                removed.or_else(|| saved.as_ref().and_then(block_entity_from_nbt));
                            self.custom_block_entity_data.remove(position);
                        }
                        true
                    },
                )?;
                // Mark chunk dirty if it isn't already
                if replaced_block_state_id != block_state_id && !chunk.is_dirty() {
                    chunk.mark_dirty(true);
                }
                Some(BlockChange {
                    previous: replaced_block_state_id,
                    outgoing_entity,
                })
            })
            .flatten()
    }

    /// Everything `set_block_state` does after the chunk write: callbacks, neighbour updates,
    /// client sync, POI and lighting.
    fn update_poi(
        &self,
        position: &BlockPos,
        old_state_id: BlockStateId,
        new_state_id: BlockStateId,
    ) {
        let old = PoiType::from_state_id(old_state_id.as_u16());
        let new = PoiType::from_state_id(new_state_id.as_u16());
        if old == new {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if old.is_some() {
            poi.remove(position);
        }
        if let Some(poi_type) = new {
            poi.add_poi(*position, poi_type);
        }
    }

    fn on_block_state_set(
        self: &Arc<Self>,
        position: &BlockPos,
        change: BlockChange,
        mut block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        let replaced_block_state_id = change.previous;
        if change
            .outgoing_entity
            .as_deref()
            .is_some_and(MovingBlocks::is_moving_block)
        {
            self.moving_blocks.untrack(position);
        }
        if !flags.contains(BlockFlags::FORCE_STATE) && replaced_block_state_id == block_state_id {
            return block_state_id;
        }

        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        let is_new_block = old_block != new_block;
        let block_moved = flags.contains(BlockFlags::MOVED);

        if let Some(entity) = change.outgoing_entity {
            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                entity.pre_remove_side_effects(self, replaced_block_state_id);
                entity.clone().on_block_replaced(self, position);
            }
            entity.set_removed(self);
            let Some(current) = self.get_block_state_id_if_loaded(position) else {
                return replaced_block_state_id;
            };
            if current.to_block() != new_block
                || (new_block.has_block_entity() && self.get_block_entity(position).is_some())
            {
                // The nested write only saw the intermediate state, not the departing block entity.
                if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                    self.send_block_updated(position, replaced_block_state_id, current);
                }
                self.update_block_neighbors(position, replaced_block_state_id, current, flags);
                self.update_block_lighting(position, replaced_block_state_id, current);
                if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved {
                    self.update_neighbour_for_output_signal(position, old_block);
                }
                return replaced_block_state_id;
            }
            // A same-block update skips placement, so finish it with the latest state.
            block_state_id = current;
        }
        if is_new_block
            && old_block.has_block_entity()
            && !detach_before_callbacks(old_block, new_block)
            && let Some(entity) = self.get_block_entity(position)
        {
            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                entity.pre_remove_side_effects(self, replaced_block_state_id);
                entity.on_block_replaced(self, position);
            }
            self.remove_block_entity(position);
        }

        if is_new_block && (flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved) {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                position,
                replaced_block_state_id,
                block_moved,
                flags,
            );
        }

        if !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK)
            && replaced_block_state_id != block_state_id
        {
            self.on_block_placed(
                position,
                new_block,
                block_state_id,
                replaced_block_state_id,
                block_moved,
            );
        } else if is_new_block
            && new_block.has_block_entity()
            && self.get_block_entity(position).is_none()
            && let Some(entity) =
                crate::block::entities::create_block_entity_for_state(block_state_id, *position)
        {
            self.add_block_entity(entity);
        }

        if !is_new_block && new_block == &Block::CREAKING_HEART {
            self.level
                .read_chunk_sync(&position.chunk_position(), |chunk| {
                    self.refresh_heart_ticker(chunk, *position);
                });
        }

        // Level.java setBlock
        if self.get_block_state_id(position) == block_state_id {
            if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                self.send_block_updated(position, replaced_block_state_id, block_state_id);
            }

            self.update_block_neighbors(position, replaced_block_state_id, block_state_id, flags);
            self.update_poi(position, replaced_block_state_id, block_state_id);
        }

        self.update_block_lighting(position, replaced_block_state_id, block_state_id);
        replaced_block_state_id
    }

    fn update_block_lighting(
        &self,
        position: &BlockPos,
        previous: BlockStateId,
        current: BlockStateId,
    ) {
        // Redstone re-routing, fences connecting, leaves updating their distance: most
        // block changes leave every light property alone and never reach the engine.
        let old_state = previous.to_state();
        let new_state = current.to_state();
        if pumpkin_world::lighting::LightEngine::has_different_light_properties(
            old_state, new_state,
        ) {
            self.level.light_engine.update_lighting_at(*position);
        }
    }

    /// Runs the placed callbacks for a block and its fluid, like vanilla `BlockState.onPlace`.
    pub(crate) fn on_block_placed(
        self: &Arc<Self>,
        position: &BlockPos,
        new_block: &Block,
        block_state_id: BlockStateId,
        replaced_block_state_id: BlockStateId,
        moved: bool,
    ) {
        self.block_registry.on_placed(
            self,
            new_block,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
        if new_block == replaced_block_state_id.to_block() {
            return;
        }
        let new_fluid = self.get_fluid(position);
        self.block_registry.on_placed_fluid(
            self,
            new_fluid,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
    }

    pub fn break_block(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
    ) -> Option<BlockStateId> {
        self.break_block_inner(position, cause, flags, None, None, None)
    }

    /// Direct player mining, excluding secondary breaks such as the other half of a door.
    pub(crate) fn mine_block(
        self: &Arc<Self>,
        position: &BlockPos,
        player: &Arc<Player>,
        flags: BlockFlags,
        tool: &ItemStack,
    ) -> Option<BlockStateId> {
        self.break_block_inner(
            position,
            Some(player),
            flags,
            None,
            Some(player.as_ref()),
            Some(tool),
        )
    }

    /// Breaks a block on behalf of a non-player only if it still matches the
    /// expected state after the break event. Loot requires a successful write.
    pub(crate) fn break_block_if_state(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        breaker: Option<&dyn EntityBase>,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        self.break_block_inner(position, None, flags, Some(expected), breaker, None)
    }

    fn reject_protected_break(&self, cause: Option<&Arc<Player>>, position: &BlockPos) -> bool {
        if let Some(player) = cause
            && self.is_in_spawn_protection(player, position)
        {
            player.send_system_message(&TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            return true;
        }

        false
    }

    fn will_destroy(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block_state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        breaker: Option<&dyn EntityBase>,
        mining: bool,
    ) -> Option<&'static BlockState> {
        // Both tool and projectile shattering must wait for the break veto.
        let broken_block_state =
            crate::block::blocks::decorated_pot::DecoratedPotBlock::will_destroy(
                self,
                position,
                broken_block_state,
                cause,
                breaker,
            )?;
        // Block.playerWillDestroy runs after the break veto and before removal.
        if let Some(player) = cause.filter(|_| mining) {
            self.emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::BlockDestroy.name(),
                position.to_centered_f64(),
                &game_event::GameEventContext::new(Some(player.as_ref()), Some(broken_block_state)),
            );
            if self.get_block_state_id(position) != broken_block_state.id
                || !Arc::ptr_eq(&player.world(), self)
            {
                return None;
            }
        }
        Some(broken_block_state)
    }

    fn break_block_inner(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
        expected: Option<BlockStateId>,
        breaker: Option<&dyn EntityBase>,
        mining_tool: Option<&ItemStack>,
    ) -> Option<BlockStateId> {
        if self.reject_protected_break(cause, position) {
            return None;
        }

        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() || expected.is_some_and(|id| id != broken_block_state.id) {
            return None;
        }

        let mut flags = flags;
        let state_id = broken_block_state.id;
        let (experience, heart) =
            self.fire_block_break_event(position, broken_block, state_id, cause, &mut flags)?;
        let state = self.will_destroy(
            position,
            broken_block_state,
            cause,
            breaker,
            mining_tool.is_some(),
        )?;
        let infested = broken_block.id.host_by_infested().is_some();
        let tool = mining_tool
            .cloned()
            .or_else(|| cause.map(|player| player.inventory().held_item()));
        let drops = !flags.contains(BlockFlags::SKIP_DROPS);
        let release = infested && drops && !cause.is_some_and(|player| player.is_creative());
        let params =
            self.break_loot_params(position, state, tool.clone(), breaker, cause.is_some());
        let player = cause.filter(|player| !player.is_creative());
        let evacuating_player = player.filter(|_| {
            tool.as_ref()
                .is_some_and(|tool| BeehiveBlock::releases_bees_when_mined(broken_block, tool))
        });
        let source = breaker.filter(|_| drops);
        if !BeehiveBlock::evacuate_for_drop(self, position, state_id, source, evacuating_player) {
            return None;
        }
        // Level.destroyBlock rolls against the live block. Player mining rolls after removal.
        let guarded_pot = broken_block == &Block::DECORATED_POT && expected.is_some();
        let rolled = ((infested || guarded_pot) && cause.is_none() && drops)
            .then(|| crate::block::roll_loot(self, broken_block, &params));
        let block_entity = player
            .filter(|_| broken_block != &Block::CREAKING_HEART && broken_block.has_block_entity())
            .and_then(|player| {
                self.get_block_entity(position)
                    .map(|entity| (player, entity))
            });
        // Publish the removal before a drop listener can refill a hive or replace the air.
        let removed = if broken_block == &Block::CREAKING_HEART {
            Some(self.remove_creaking_heart(position, state_id, flags, heart.as_ref(), |entity| {
                if let Some(player) = cause {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::player_will_destroy(
                        self, position, entity, player, experience,
                    );
                }
            })?)
        } else if infested || evacuating_player.is_some() {
            Some(self.remove_block_before_loot(position, state.id, flags)?)
        } else {
            None
        };
        let committed = if expected.is_some() && removed.is_none() {
            let replacement = Fluid::fluid_state_of(state.id).1.block_state_id;
            let previous = self.write_block_state_if(position, replacement, |id| id == state.id)?;
            Some((previous, replacement))
        } else {
            None
        };

        let creative_beehive_drop = if drops && cause.is_some_and(|player| player.is_creative()) {
            BeehiveBlock::creative_drop_stack(self, position, broken_block, state.id)
        } else {
            None
        };
        let pending = (removed.is_none() && committed.is_none()).then_some(state.id);
        let outgoing = committed
            .as_ref()
            .and_then(|(change, _)| change.outgoing_entity.as_deref());
        if drops
            && creative_beehive_drop.is_none()
            && !self.drop_break_loot(position, broken_block, &params, rolled, pending, outgoing)
        {
            return None;
        }

        let (broken_state_id, new_state_id) =
            removed.unwrap_or_else(|| self.replace_broken_block_state(position, flags, committed));
        if let Some(stack) = creative_beehive_drop {
            self.drop_creative_hive(position, stack);
        }
        if release {
            let spawn_tool = tool.as_ref().unwrap_or(ItemStack::EMPTY);
            InfestedBlock::spawn_after_break(self, position, spawn_tool);
        }
        if let Some((player, entity)) = block_entity
            && let Some(tool) = tool
        {
            entity.on_player_destroyed(self, broken_state_id, player, &tool);
        }
        self.notify_block_broken(position, broken_state_id, new_state_id, cause);
        Some(broken_state_id)
    }

    fn drop_creative_hive(self: &Arc<Self>, position: &BlockPos, stack: ItemStack) {
        // The stack already owns the outgoing hive's components.
        for item in crate::block::fire_block_drop_event(self, position, vec![stack]) {
            self.spawn_item_at(position.to_f64(), item);
        }
    }

    fn break_loot_params<'a>(
        &'a self,
        position: &BlockPos,
        broken_block_state: &'static BlockState,
        tool: Option<ItemStack>,
        breaker: Option<&'a dyn EntityBase>,
        player_break: bool,
    ) -> loot::LootContextParameters<'a> {
        loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(if breaker.is_some() {
                position.to_centered_f64()
            } else {
                position.to_f64()
            }),
            this_entity: breaker,
            killed_by_player: Some(player_break),
            ..Default::default()
        }
    }

    /// Drops the broken block's loot. Returns `false` when a drop listener replaced the block
    /// still `pending` removal, which stops the break; a moved player still loses the block,
    /// or it could be mined again.
    // TODO: vanilla removes the block before `playerDestroy` drops its loot.
    fn drop_break_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        params: &loot::LootContextParameters,
        rolled: Option<Vec<ItemStack>>,
        pending: Option<BlockStateId>,
        outgoing: Option<&dyn BlockEntity>,
    ) -> bool {
        let items = rolled.unwrap_or_else(|| crate::block::roll_loot(self, broken_block, params));
        if broken_block == &Block::DECORATED_POT && outgoing.is_some() {
            // The committed write already detached the pot that owns the decorations.
            for stack in crate::block::finish_loot_with_entity(
                self,
                broken_block,
                position,
                params.tool.as_ref(),
                items,
                outgoing,
            ) {
                self.drop_stack(position, stack);
            }
        } else {
            crate::block::drop_rolled_loot(self, broken_block, position, true, params, items);
        }
        pending.is_none_or(|state| self.get_block_state_id(position) == state)
    }

    pub(crate) fn remove_creaking_heart(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        heart: Option<&Arc<dyn BlockEntity>>,
        on_removed: impl FnOnce(&dyn BlockEntity),
    ) -> Option<(BlockStateId, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let change = self.write_block_state_checked(
            position,
            replacement,
            |id| id == expected,
            |live| match (heart, live) {
                (Some(expected), Some(current)) => Arc::ptr_eq(expected, current),
                (None, None) => true,
                _ => false,
            },
        )?;
        // A death or drop listener can place a new heart, even with the same state.
        if let Some(entity) = change.outgoing_entity.as_deref() {
            on_removed(entity);
        }
        Some((
            self.on_block_state_set(position, change, replacement, flags),
            replacement,
        ))
    }

    fn remove_block_before_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
    ) -> Option<(BlockStateId, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let previous =
            self.set_block_state_if(position, replacement, flags, |id| id == expected)?;
        Some((previous, replacement))
    }

    fn replace_broken_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        flags: BlockFlags,
        committed: Option<(BlockChange, BlockStateId)>,
    ) -> (BlockStateId, BlockStateId) {
        if let Some((previous, replacement)) = committed {
            return (
                self.on_block_state_set(position, previous, replacement, flags),
                replacement,
            );
        }
        // Level.destroyBlock: the fluid's legacy block, air when empty.
        let replacement = Fluid::fluid_state_of(self.get_block_state_id(position))
            .1
            .block_state_id;
        (
            self.set_block_state(position, replacement, flags),
            replacement,
        )
    }

    fn fire_block_break_event(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        state: BlockStateId,
        cause: Option<&Arc<Player>>,
        flags: &mut BlockFlags,
    ) -> Option<(u32, Option<Arc<dyn BlockEntity>>)> {
        let heart = if broken_block == &Block::CREAKING_HEART {
            match self.get_block_entity_if_chunk_loaded(position) {
                BlockEntityLookup::Loaded(heart) => heart,
                BlockEntityLookup::Unloaded => return None,
            }
        } else {
            None
        };
        let original_pot = (broken_block == &Block::DECORATED_POT && cause.is_none())
            .then(|| self.get_block_entity(position))
            .flatten();
        if flags.contains(BlockFlags::SKIP_DROPS)
            && cause.is_some_and(|p| p.gamemode.load() == pumpkin_util::GameMode::Creative)
            && (self
                .get_block_entity(position)
                .is_some_and(|entity| entity.drops_for_creative_player())
                || BeehiveBlock::creative_drop_stack(self, position, broken_block, state).is_some())
        {
            flags.remove(BlockFlags::SKIP_DROPS);
        }

        let mut event = BlockBreakEvent::new(
            self.clone(),
            cause.cloned(),
            broken_block,
            *position,
            cause
                .filter(|_| broken_block == &Block::CREAKING_HEART)
                .map_or(0, |player| {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::break_experience(
                        self, state, player,
                    )
                }),
            !flags.contains(BlockFlags::SKIP_DROPS),
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        // handlers may also replace the block or move the player
        if event.cancelled
            || self.get_block_state_id(position) != state
            || original_pot.is_some_and(|original| {
                !self
                    .get_live_block_entity(position)
                    .is_some_and(|live| Arc::ptr_eq(&original, &live))
            })
            || cause.is_some_and(|player| !Arc::ptr_eq(&player.world(), self))
        {
            return None;
        }
        if event.drop {
            flags.remove(BlockFlags::SKIP_DROPS);
        } else {
            flags.insert(BlockFlags::SKIP_DROPS);
        }
        Some((event.exp, heart))
    }

    fn destroy_particles_event(block: &Block) -> WorldEvent {
        if block == &Block::STRAW_BED {
            WorldEvent::ParticlesDestroyBlock
        } else {
            WorldEvent::ParticlesAndSoundDestroyBlock
        }
    }

    fn notify_block_broken(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_state_id: BlockStateId,
        new_state_id: BlockStateId,
        cause: Option<&Arc<Player>>,
    ) {
        let broken_block = Block::from_state_id(broken_state_id);
        if !broken_block.is_air() && broken_state_id != new_state_id {
            let event = if cause.is_some() {
                WorldEvent::ParticlesAndSoundDestroyBlock
            } else {
                Self::destroy_particles_event(broken_block)
            };
            // Java predicts its own break effect; Bedrock needs the server event.
            self.sync_world_event_from(
                cause.map(AsRef::as_ref),
                event,
                *position,
                broken_state_id.as_u16().into(),
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_bedrock(position.chunk_position(), &be_packet);
        }
        if broken_state_id != new_state_id {
            crate::entity::mob::piglin_ai::PiglinAi::on_guarded_block_broken(
                self,
                broken_block,
                cause,
            );
        }
    }

    #[must_use]
    pub fn get_block_drops(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        entity: Option<&dyn EntityBase>,
    ) -> Vec<ItemStack> {
        let (block, state) = self.get_block_and_state(position);
        if state.is_air() {
            return Vec::new();
        }
        if state.tool_required()
            && !tool
                .as_ref()
                .is_some_and(|stack| stack.is_correct_for_drops(block))
        {
            return Vec::new();
        }
        let Some(loot_table) = block.loot_table.and_then(|key| self.get_loot_table(key)) else {
            return Vec::new();
        };
        let seed: i64 = rand::random();
        let params = crate::world::loot::LootContextParameters {
            world: Some(self),
            tool: Some(tool.unwrap_or_else(|| ItemStack::EMPTY.clone())),
            block_state: Some(state),
            position: Some(position.to_f64()),
            this_entity: entity,
            ..Default::default()
        };
        let mut items = crate::world::loot::generate_loot_from_handle(&loot_table, seed, &params);
        let tool_for_components = params.tool.as_ref();
        if !items.is_empty()
            && let Some(block_entity) = self.get_block_entity(position)
        {
            for stack in &mut items {
                if block_entity.is_loot_item(block, stack) {
                    block_entity.collect_loot_components(stack, tool_for_components);
                }
            }
        }
        items
    }

    pub fn break_block_naturally(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        trigger_effect: bool,
        mut flags: BlockFlags,
    ) -> bool {
        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() {
            return false;
        }

        let infested = broken_block.id.host_by_infested().is_some();
        let can_harvest = !broken_block_state.tool_required()
            || tool
                .as_ref()
                .is_none_or(|stack| stack.is_correct_for_drops(broken_block));
        let claims_drops = !flags.contains(BlockFlags::SKIP_DROPS) && can_harvest;
        // Copied first: the loot context below takes `tool`.
        let spawn_tool = (infested && claims_drops)
            .then(|| tool.clone().unwrap_or_else(|| ItemStack::EMPTY.clone()));

        let params = loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(position.to_f64()),
            ..Default::default()
        };
        let items = claims_drops.then(|| crate::block::roll_loot(self, broken_block, &params));
        flags.insert(BlockFlags::SKIP_DROPS);
        let removed = if infested {
            let Some(change) =
                self.remove_block_before_loot(position, broken_block_state.id, flags)
            else {
                return false;
            };
            Some(change)
        } else {
            None
        };

        if let Some(items) = items {
            crate::block::drop_rolled_loot(self, broken_block, position, true, &params, items);
        }

        let (broken_state_id, new_state_id) =
            removed.unwrap_or_else(|| self.replace_broken_block_state(position, flags, None));
        if let Some(spawn_tool) = spawn_tool {
            InfestedBlock::spawn_after_break(self, position, &spawn_tool);
        }
        let broken_block = Block::from_state_id(broken_state_id);
        if trigger_effect && !broken_block.is_air() && broken_state_id != new_state_id {
            let je_packet = CWorldEvent::new(
                Self::destroy_particles_event(broken_block) as i32,
                *position,
                broken_state_id.as_u16().into(),
                false,
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_editioned(position.chunk_position(), &je_packet, &be_packet);
        }

        broken_state_id != new_state_id || !broken_block.is_air()
    }

    pub fn get_biome(&self, position: &BlockPos) -> &'static Biome {
        self.level.try_get_biome(position).unwrap_or(&Biome::PLAINS)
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

    #[must_use]
    pub fn is_valid(dest: BlockPos) -> bool {
        Self::is_valid_horizontally(dest) && Self::is_valid_vertically(dest.0.y)
    }
    #[must_use]
    pub fn is_valid_horizontally(dest: BlockPos) -> bool {
        // Note: 30_000_000 is not valid, but -30_000_000 is.
        (-30_000_000..30_000_000).contains(&dest.0.x)
            && (-30_000_000..30_000_000).contains(&dest.0.z)
    }
    #[must_use]
    pub fn is_valid_vertically(y: i32) -> bool {
        // Note: 20_000_000 is not valid, but -20_000_000 is.
        (-20_000_000..20_000_000).contains(&y)
    }
    #[must_use]
    pub fn is_in_build_limit(&self, dest: BlockPos) -> bool {
        self.is_in_height_limit(dest.0.y) && Self::is_valid_horizontally(dest)
    }
    #[must_use]
    pub fn is_in_height_limit(&self, y: i32) -> bool {
        (self.get_bottom_y()..=self.get_top_y()).contains(&y)
    }
    pub const fn get_bottom_y(&self) -> i32 {
        self.dimension.min_y
    }
    pub const fn get_top_y(&self) -> i32 {
        self.dimension.min_y + self.dimension.height - 1
    }
    /// Gets a `Block` from the block registry. Returns `Block::AIR` if the block was not found.
    pub fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_state_id_if_loaded(position)
            .map_or(&Block::AIR, Block::from_state_id)
    }

    #[must_use]
    pub fn get_block_state_id_if_loaded(&self, position: &BlockPos) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }

        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level.read_chunk_sync(&chunk_coordinate, |chunk| {
            chunk
                .section
                .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
        })?
    }

    #[must_use]
    pub fn get_block_state_if_loaded(&self, position: &BlockPos) -> Option<&'static BlockState> {
        self.get_block_state_id_if_loaded(position)
            .map(BlockState::from_id)
    }

    #[must_use]
    pub fn is_loaded(&self, position: &BlockPos) -> bool {
        self.get_block_state_id_if_loaded(position).is_some()
    }

    /// Whether every chunk touching the block rectangle is loaded.
    #[must_use]
    pub fn has_chunks_at(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
        (x0 >> 4..=x1 >> 4).all(|chunk_x| {
            (z0 >> 4..=z1 >> 4)
                .all(|chunk_z| self.level.is_chunk_loaded(&Vector2::new(chunk_x, chunk_z)))
        })
    }

    /// Whether `pos` lies in a piece of a generated structure from the `structures` tag.
    #[must_use]
    pub fn has_structure_piece_at(
        &self,
        pos: BlockPos,
        structures: &pumpkin_data::tag::Tag,
    ) -> bool {
        let wanted: Vec<_> = structures
            .values()
            .iter()
            .filter_map(pumpkin_data::structures::StructureKeys::from_name)
            .collect();
        self.level.world_gen().has_structure_piece_at(pos, &wanted)
    }

    /// A random living player in this world.
    #[must_use]
    pub fn get_random_player(&self) -> Option<Arc<Player>> {
        let players: Vec<_> = self
            .players
            .load()
            .iter()
            .filter(|player| player.living_entity.entity.is_alive())
            .cloned()
            .collect();
        players.choose(&mut rng()).cloned()
    }

    pub fn get_fluid(&self, position: &BlockPos) -> &'static pumpkin_data::fluid::Fluid {
        let id = self.get_block_state_id(position);
        Fluid::of_block_state(id)
    }

    pub fn get_block_and_fluid(
        &self,
        position: &BlockPos,
    ) -> (
        &'static pumpkin_data::Block,
        &'static pumpkin_data::fluid::Fluid,
    ) {
        let id = self.get_block_state_id(position);
        (id.to_block(), Fluid::of_block_state(id))
    }

    pub fn get_fluid_and_fluid_state(&self, position: &BlockPos) -> (&'static Fluid, FluidState) {
        Fluid::fluid_state_of(self.get_block_state_id(position))
    }

    /// Whether the fluid at `position` is in `tag`, with a source counting as the still fluid.
    pub fn fluid_state_has_tag(
        &self,
        position: &BlockPos,
        tag: &'static pumpkin_data::tag::Tag,
    ) -> bool {
        use pumpkin_data::tag::Taggable;
        let (fluid, state) = self.get_fluid_and_fluid_state(position);
        let fluid = if !state.is_source {
            fluid
        } else if fluid.matches_type(&Fluid::WATER) {
            &Fluid::WATER
        } else if fluid.matches_type(&Fluid::LAVA) {
            &Fluid::LAVA
        } else {
            fluid
        };
        fluid.has_tag(tag)
    }

    /// `FluidState#getHeight` includes the full block when the same fluid is above.
    /// Keep `state.height` as the own height used by flow-velocity calculations.
    pub fn get_fluid_height(&self, position: &BlockPos, fluid: &Fluid, state: &FluidState) -> f32 {
        pumpkin_world::world::fluid_height(self, position, fluid, state)
    }

    /// `FluidState#getHeightForCamera` fills source fluid up to a sturdy ceiling.
    pub fn get_fluid_height_for_camera(
        &self,
        position: &BlockPos,
        fluid: &Fluid,
        state: &FluidState,
    ) -> f32 {
        if state.is_source
            && self
                .get_block_state(&position.up())
                .is_side_solid(BlockDirection::Down)
        {
            1.0
        } else {
            self.get_fluid_height(position, fluid, state)
        }
    }

    pub fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id)
    }

    /// Gets the `BlockState` from the block registry. Returns Air if the block state was not found.
    pub fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        let id = self.get_block_state_id(position);
        BlockState::from_id(id)
    }

    /// Gets the Block + Block state from the Block Registry, Returns Air if the Block state has not been found
    pub fn get_block_and_state(
        &self,
        position: &BlockPos,
    ) -> (&'static Block, &'static BlockState) {
        let id = self.get_block_state_id(position);
        BlockState::from_id_with_block(id)
    }

    /// Gets the Block + state id from the Block Registry, Returns Air if the Block state has not been found
    pub fn get_block_and_state_id(&self, position: &BlockPos) -> (&'static Block, BlockStateId) {
        let id = self.get_block_state_id(position);
        (Block::from_state_id(id), id)
    }

    /// Fires `event` and returns it, or `None` if it was cancelled, `block` is not at `position`,
    /// or a handler changed the state there.
    pub fn fire_block_event<E>(&self, position: &BlockPos, block: &Block, mut event: E) -> Option<E>
    where
        E: crate::plugin::api::events::Payload + crate::plugin::api::events::Cancellable + 'static,
    {
        // TODO: skip the state reads when no handler listens; this runs on every fluid spread.
        let state_id = self.get_block_state_id(position);
        if Block::from_state_id(state_id) != block {
            return None;
        }
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        (!event.cancelled() && self.get_block_state_id(position) == state_id).then_some(event)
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

    /// Sends output-signal updates and persists dirty block entities changed this tick.
    fn flush_block_entities(self: &Arc<Self>, mut entities: Vec<Arc<dyn BlockEntity>>) {
        // A comparator callback can dirty another entity during this pass.
        for be in &entities {
            // Vanilla `BlockEntity.setChanged` -> `Level.updateNeighbourForOutputSignal`.
            if !be.is_comparator_dirty() {
                continue;
            }
            be.clear_comparator_dirty();
            let pos = be.get_position();
            // The chunk may have unloaded since the entity was collected.
            if let Some(state_id) = self.get_block_state_id_if_loaded(&pos) {
                self.update_neighbour_for_output_signal(&pos, state_id.to_block());
            }
        }
        entities.retain(|be| be.is_dirty());
        for group in entities
            .chunk_by(|a, b| a.get_position().chunk_position() == b.get_position().chunk_position())
        {
            let chunk_pos = group[0].get_position().chunk_position();
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                self.write_block_entities_to_chunk(chunk, group);
            });
        }
    }

    /// Mirrors `ServerLevel.updateNeighboursOnBlockSet(pos, oldState)`.
    pub fn update_neighbours_on_block_set(
        self: &Arc<Self>,
        pos: &BlockPos,
        old_state_id: BlockStateId,
    ) {
        let current_state_id = self.get_block_state_id(pos);
        let current_block = Block::from_state_id(current_state_id);
        let old_block = Block::from_state_id(old_state_id);
        if old_block != current_block {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                pos,
                old_state_id,
                false,
                BlockFlags::NOTIFY_NEIGHBORS,
            );
        }
        self.update_neighbors_at(pos, current_block, None);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(pos, current_block);
        }
    }

    /// Loads custom NBT into the block entity at `pos` while preserving its `id` and coordinates.
    /// Returns `None` if no block entity exists at `pos`, or `Some(changed)` indicating whether
    /// the serialized block-entity fields changed.
    pub fn load_block_entity_nbt(
        self: &Arc<Self>,
        pos: BlockPos,
        tag: &NbtCompound,
    ) -> Option<bool> {
        let existing = self.get_block_entity(&pos)?;
        let mut before = NbtCompound::new();
        existing.write_nbt(&mut before);

        let mut load_nbt = tag.clone();
        load_nbt.put_string("id", existing.resource_location().to_string());
        load_nbt.put_int("x", pos.0.x);
        load_nbt.put_int("y", pos.0.y);
        load_nbt.put_int("z", pos.0.z);
        // A beacon menu holds the live data delegate across /data edits.
        let reloaded = if let Some(beacon) = existing.as_any().downcast_ref::<BeaconBlockEntity>() {
            beacon.load_additional(&load_nbt);
            existing.clone()
        } else if let Some(sulfur) = existing.as_any().downcast_ref::<PotentSulfurBlockEntity>() {
            sulfur.load_additional(&load_nbt);
            existing.clone()
        } else if let Some(command) = existing.as_any().downcast_ref::<CommandBlockEntity>() {
            // A running command can edit its own block and still has to report its result.
            let was_auto = command.auto.load(Ordering::Relaxed);
            command.load_additional(&load_nbt);
            crate::block::blocks::command::CommandBlock::schedule_auto_if_needed(
                self, command, &pos, was_auto,
            );
            existing.clone()
        } else {
            if let Some(pot) = existing.as_any().downcast_ref::<DecoratedPotBlockEntity>() {
                pot.exclude_active_roll(&mut load_nbt);
            }
            block_entity_from_nbt(&load_nbt)?
        };

        let mut after = NbtCompound::new();
        reloaded.write_nbt(&mut after);
        let changed = before != after;

        reloaded.set_world(Arc::downgrade(self));
        self.add_block_entity(reloaded.clone());
        let mut full_nbt = NbtCompound::new();
        reloaded.write_internal(&mut full_nbt);
        self.add_block_entity_nbt(pos, &full_nbt);

        reloaded.on_nbt_loaded(self, Some(existing.as_ref()));
        if changed {
            reloaded.set_changed(self);
        }
        let current_state_id = self.get_block_state_id(&pos);
        self.send_block_updated(&pos, current_state_id, current_state_id);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(&pos, Block::from_state_id(current_state_id));
        }

        Some(changed)
    }

    /// Mirrors `BlockInput.place(level, pos, update)`.
    pub fn place_block_input(
        self: &Arc<Self>,
        pos: &BlockPos,
        input: &crate::command::argument_types::block::BlockInput,
        flags: BlockFlags,
    ) -> bool {
        let mut state_id = if flags.contains(BlockFlags::UPDATE_KNOWN_SHAPE) {
            input.state_id
        } else {
            let shaped = self.update_from_neighbor_shapes(input.state_id, pos);
            if pumpkin_data::block_properties::is_air(shaped) {
                input.state_id
            } else {
                shaped
            }
        };
        state_id = input.overwrite_defined_properties(state_id);

        let replaced_state_id = self.set_block_state(pos, state_id, flags);
        let nbt_affected = input
            .nbt
            .as_ref()
            .is_some_and(|tag| self.load_block_entity_nbt(*pos, tag) == Some(true));

        replaced_state_id != state_id || nbt_affected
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
            self.add_block_entity_nbt(block_pos, &full_nbt);
        } else {
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                chunk.mark_dirty(true);
            });
        }
    }

    pub fn add_block_entity_nbt(&self, block_pos: BlockPos, nbt: &NbtCompound) {
        self.store_block_entity_nbt(block_pos, nbt, None);
    }

    fn store_block_entity_nbt(
        &self,
        block_pos: BlockPos,
        nbt: &NbtCompound,
        expected: Option<&Arc<dyn BlockEntity>>,
    ) {
        let chunk_pos = block_pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A listener or a concurrent removal can detach the entity during serialization.
            if let Some(expected) = expected
                && !self
                    .get_live_block_entity(&block_pos)
                    .is_some_and(|live| Arc::ptr_eq(&live, expected))
            {
                return;
            }
            pending.insert(block_pos, nbt.clone());
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            chunk.mark_dirty(true);
            self.pending_block_entity_migrations.push(chunk_pos);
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
                self.block_entities
                    .remove_if(&chunk_pos, |_, entities| entities.is_empty());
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

    fn index_test_instance_pois(&self, chunk_pos: Vector2<i32>) {
        let positions = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter_map(|(pos, nbt)| {
                        (nbt.get_string("id")
                            == Some(
                                crate::block::entities::test_instance_block::TestInstanceBlockBlockEntity::ID,
                            ))
                        .then_some(*pos)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if positions.is_empty() {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in positions {
            poi.add_poi(pos, PoiType::TestInstance);
        }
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
        let block_entity_nbt = block_entity.chunk_data_nbt();
        if let Some(full_nbt) = Self::pending_block_entity_nbt(
            block_entity.as_ref(),
            block_pos,
            block_entity_nbt.as_ref(),
        ) {
            self.store_block_entity_nbt(block_pos, &full_nbt, Some(block_entity));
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

    pub fn emit_game_event(&self, event_key: impl Into<String>, position: Vector3<f64>) {
        self.emit_game_event_with_context(
            event_key,
            position,
            &game_event::GameEventContext::new(None, None),
        );
    }

    pub fn emit_game_event_with_context(
        &self,
        event_key: impl Into<String>,
        position: Vector3<f64>,
        context: &game_event::GameEventContext<'_>,
    ) {
        let mut event = crate::plugin::api::events::world::generic_game::GenericGameEvent::new(
            event_key.into(),
            position,
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return;
        }
        if let Some(kind) = pumpkin_data::game_event::GameEvent::from_name(&event.event_key) {
            self.post_game_event(kind, event.position, context);
        }
    }

    pub async fn unload(self: &Arc<Self>) {
        let event =
            crate::plugin::api::events::world::world_load::WorldUnloadEvent::new(self.clone());
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire(&server, event).await;
        }
    }

    async fn save_forced_chunks(&self) {
        let forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let folder = self.level.level_folder.dim_folder.clone();
        match tokio::task::spawn_blocking(move || {
            pumpkin_world::world_info::data_files::write_forced_chunks(&folder, forced_chunks)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!("Failed to save forced chunks: {error}"),
            Err(error) => warn!("Failed to save forced chunks: {error}"),
        }
    }

    async fn snapshot_entities(
        &self,
        save_all_entities: bool,
        retry_busy: bool,
        arena: &[Vector2<i32>],
    ) -> Result<IncompleteSnapshots, String> {
        if !save_all_entities && arena.is_empty() {
            return Ok(IncompleteSnapshots::default());
        }
        let positions: FxHashSet<_> = arena.iter().copied().collect();
        let live_chunks = || {
            if save_all_entities {
                self.level.snapshot_live_entity_chunks()
            } else {
                positions
                    .iter()
                    .filter_map(|pos| {
                        let chunk = self.level.get_entity_chunk_sync(pos)?;
                        let revision = chunk.live_revision()?;
                        Some((*pos, (chunk, revision)))
                    })
                    .collect()
            }
        };
        for attempt in 0..2 {
            let live = live_chunks();
            let entities = self.entities.load_full();
            // A previously dormant chunk may have finished registration
            // between the two reads, even if none of its entities survived.
            if live_chunks().keys().any(|pos| !live.contains_key(pos)) {
                continue;
            }
            let live_positions = live.keys().copied().collect();
            // Sample before any serializer can move a previously captured root.
            let selected: Vec<_> = entities
                .iter()
                .filter(|entity| !entity.get_entity().is_removed())
                .map(|entity| (saved_chunk_pos(entity.as_ref()), entity))
                .filter(|(pos, _)| save_all_entities || positions.contains(pos))
                .collect();
            #[cfg(test)]
            if let Some(hook) = self.before_entity_capture.lock().unwrap().take() {
                hook();
            }
            self.begin_cargo_capture();
            let mut player_owned = FxHashMap::default();
            let (mut groups, busy) = self.capture_entity_chunks_with_owners(
                &entities,
                &live_positions,
                (!save_all_entities).then_some(&positions),
                false,
                &mut player_owned,
            );
            #[cfg(test)]
            if let Some(hook) = self.after_entity_capture.lock().unwrap().take() {
                hook();
            }
            let mut refused = FxHashSet::default();
            // The last attempt can still persist independent chunks.
            if busy.is_empty() || !retry_busy {
                let Some(generated) = self
                    .prepare_generated_snapshot(
                        entity_persistence::SnapshotSelection {
                            entities: &selected,
                            player_owned: &player_owned,
                        },
                        &live,
                        &groups,
                        &busy,
                        &mut refused,
                        save_all_entities,
                    )
                    .await?
                else {
                    if attempt == 0 {
                        tokio::task::yield_now().await;
                    }
                    continue;
                };
                let destinations = self
                    .prepare_entity_destinations(&mut groups, &mut refused)
                    .await;
                self.generated_spawns
                    .track_saved_trees(&groups, &generated.captured, &refused);
                self.commit_entity_snapshot(
                    generated,
                    destinations,
                    groups,
                    &live_positions,
                    &refused,
                    save_all_entities,
                )
                .await?;
            }
            return Ok(IncompleteSnapshots { busy, refused });
        }
        Err("Entity chunks changed during both save attempts".into())
    }

    async fn commit_entity_snapshot(
        &self,
        mut generated: entity_persistence::GeneratedSnapshot,
        destinations: PreparedEntities<'_>,
        groups: EntitySnapshots,
        live_positions: &FxHashSet<ChunkPos>,
        refused: &FxHashSet<ChunkPos>,
        save_all_entities: bool,
    ) -> Result<(), String> {
        let records = generated
            .records
            .take()
            .unwrap_or_else(|| snapshot_records(groups));
        let captured: Vec<_> = records
            .keys()
            .copied()
            .filter(|pos| !refused.contains(pos))
            .collect();
        // Only a full replacement proves that an older UUID disappeared.
        // Inactive chunks merge records instead, and failed saves prove nothing.
        let mut committed = FxHashMap::default();
        if save_all_entities {
            for (pos, trees) in &records {
                if refused.contains(pos) {
                    continue;
                }
                let mut ids = Vec::new();
                for record in trees {
                    crate::data::player_server::vehicle_ids(record, &mut ids);
                }
                committed.insert(*pos, ids.into_iter().collect());
            }
        }
        let preserved =
            self.store_snapshot_records(destinations, records, live_positions, false, refused);
        drop(generated);
        if save_all_entities {
            self.level
                .sync_entity_snapshots(&captured)
                .await
                .map_err(|error| error.to_string())?;
            if let Some(server) = self.server.upgrade() {
                server.player_data_storage.confirm_vehicle_records(
                    self,
                    &committed,
                    &preserved,
                    live_positions,
                );
                let stale = server
                    .player_data_storage
                    .stale_vehicle_records(self, Some(&committed));
                self.prune_stale_vehicles(&server, stale).await?;
            }
        }
        Ok(())
    }

    async fn snapshot_dragon_fight(
        &self,
        save_all_entities: bool,
        retry_busy: bool,
    ) -> Result<(Option<NbtCompound>, IncompleteSnapshots), String> {
        let Some(mutex) = &self.dragon_fight else {
            let incomplete = self
                .snapshot_entities(save_all_entities, retry_busy, &[])
                .await?;
            return Ok((None, incomplete));
        };
        let lock = || {
            mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        // A crystal removal can invalidate the first snapshot. Retry once for the
        // aborted ritual, but never wait on a plugin that is itself calling save-all.
        for _ in 0..2 {
            let (revision, data, arena) = {
                let fight = lock();
                if fight.arena_updates != 0 {
                    return Err("Dragon arena update in progress".into());
                }
                let arena = if fight.is_respawning() || fight.arena_revision != 0 {
                    fight.arena_chunks().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                (fight.arena_revision, fight.save(), arena)
            };
            // The arena checkpoint must include its crystal and passenger records.
            let incomplete = self
                .snapshot_entities(save_all_entities, retry_busy, &arena)
                .await?;
            if (retry_busy && !incomplete.busy.is_empty())
                || arena.iter().any(|&pos| incomplete.contains(pos))
            {
                return Ok((None, incomplete));
            }
            if !arena.is_empty() {
                self.level
                    .save_chunk_snapshot(&arena)
                    .await
                    .map_err(|err| format!("Failed to save dragon arena: {err}"))?;
            }
            let mut fight = lock();
            if fight.arena_revision == revision && fight.arena_updates == 0 {
                fight.arena_revision = 0;
                if !fight.is_respawning() {
                    fight.respawn_crystals.clear();
                }
                return Ok((Some(data), incomplete));
            }
        }
        Err("Dragon arena changed during save".into())
    }

    async fn save_dimension_data(&self, save_all_entities: bool) -> Result<(), String> {
        self.write_dimension_data(save_all_entities).await?;
        if self.dragon_fight.is_none()
            && self.dimension.minecraft_name == Dimension::THE_END.minecraft_name
        {
            return Err("Dragon fight disabled because its save could not be loaded".into());
        }
        Ok(())
    }

    async fn write_dimension_data(&self, save_all_entities: bool) -> Result<(), String> {
        // A retry can spawn deferred items and invoke plugins. Release the save
        // lock first, then recapture all dimension data under a fresh guard.
        let mut delays = [10, 20, 40, 80, 160, 320].into_iter();
        let (_save_guard, raids_data, snapshot) = loop {
            let guard = self.dimension_data_save_lock.lock().await;
            let delay = delays.next().filter(|_| save_all_entities);
            let raids_data = save_all_entities.then(|| {
                let _raids_tick = self
                    .raids_tick_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .to_save_data()
            });
            let snapshot = self
                .snapshot_dragon_fight(save_all_entities, delay.is_some())
                .await;
            if let Some(ms) = delay
                && snapshot
                    .as_ref()
                    .is_ok_and(|(_, incomplete)| !incomplete.busy.is_empty())
            {
                drop(guard);
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                self.flush_vehicle_drops();
                continue;
            }
            break (guard, raids_data, snapshot);
        };
        let folder = self.level.level_folder.dim_folder.clone();
        tokio::task::spawn_blocking(move || {
            let (fight, IncompleteSnapshots { busy, refused }) = snapshot?;
            // Only a complete dimension snapshot covers every wave's raiders.
            // A periodic dragon arena save can omit their chunks entirely.
            let raids = if !busy.is_empty() || !refused.is_empty() {
                Err(format!(
                    "Incomplete entity snapshots in chunks {busy:?}, refused {refused:?}"
                ))
            } else if let Some(raids) = raids_data {
                pumpkin_world::world_info::data_files::write_raids(&folder, &raids)
                    .map_err(|err| format!("Failed to save raids: {err}"))
            } else {
                Ok(())
            };
            if let Some(data) = fight {
                pumpkin_world::world_info::data_files::write_saved_data(
                    &folder,
                    dragon_fight::SAVE_FILE,
                    data,
                )
                .map_err(|err| format!("Failed to save dragon fight: {err}"))?;
            }
            raids
        })
        .await
        .map_err(|err| format!("Dimension save task failed: {err}"))?
    }

    pub async fn save(&self) -> Result<(), String> {
        self.flush_vehicle_drops();
        self.save_forced_chunks().await;
        let result = self.save_dimension_data(true).await;

        let chunks: Vec<Vector2<i32>> = self
            .block_entities
            .iter()
            .map(|chunk_block_entities| *chunk_block_entities.key())
            .collect();
        for chunk_pos in chunks {
            self.save_block_entities(chunk_pos);
        }

        if let Ok(mut portal_poi) = self.portal_poi.try_lock()
            && let Err(error) = portal_poi.save_all()
        {
            error!("Failed to save POI: {error}");
        }

        let custom_result = {
            let custom_data = self
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if custom_data.is_empty() {
                Ok(())
            } else {
                let custom_data_path = self
                    .level
                    .level_folder
                    .root_folder
                    .join("pumpkin_custom_data.nbt");
                pumpkin_nbt::Nbt::from(custom_data.clone())
                    .try_write()
                    .map_err(|e| format!("Failed to serialize world custom data: {e}"))
                    .and_then(|bytes| {
                        std::fs::write(custom_data_path, bytes)
                            .map_err(|e| format!("Failed to save world custom data: {e}"))
                    })
            }
        };

        self.level
            .should_save
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.level.level_channel.notify();

        if let Err(err) = &custom_result {
            error!("{err}");
        }
        result?;
        custom_result?;
        let save_event = crate::plugin::api::events::world::world_save::WorldSaveEvent::new(
            format!("{:?}", self.dimension),
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire(&server, save_event).await;
        }
        Ok(())
    }

    pub fn set_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<pumpkin_nbt::tag::NbtTag> {
        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        custom_data
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
            custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data.child_tags.insert(
                namespace.into(),
                pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
            );
        }
    }

    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }

    pub fn set_block_entity_custom_data(
        &self,
        pos: &BlockPos,
        namespace: &str,
        key: &str,
        value: pumpkin_nbt::tag::NbtTag,
    ) {
        let mut entry = self.custom_block_entity_data.entry(*pos).or_default();
        let mut namespace_data = entry
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        entry.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_block_entity_custom_data(
        &self,
        pos: &BlockPos,
        namespace: &str,
        key: &str,
    ) -> Option<pumpkin_nbt::tag::NbtTag> {
        self.custom_block_entity_data
            .get(pos)?
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_block_entity_custom_data(&self, pos: &BlockPos, namespace: &str, key: &str) {
        if let Some(mut entry) = self.custom_block_entity_data.get_mut(pos) {
            let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
                entry.child_tags.remove(namespace)
            else {
                return;
            };

            namespace_data.child_tags.remove(key);
            if !namespace_data.is_empty() {
                entry.child_tags.insert(
                    namespace.into(),
                    pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
                );
            }
        }
    }

    pub fn has_block_entity_custom_data(&self, pos: &BlockPos, namespace: &str, key: &str) -> bool {
        self.get_block_entity_custom_data(pos, namespace, key)
            .is_some()
    }

    #[must_use]
    pub fn get_loot_table(&self, key: &str) -> Option<crate::world::loot::LootTableHandle> {
        self.server.upgrade().map_or_else(
            || {
                let full_key = if key.contains(':') {
                    key.to_string()
                } else {
                    format!("minecraft:{key}")
                };
                pumpkin_data::loot_table::get_loot_table(key)
                    .or_else(|| pumpkin_data::loot_table::get_loot_table(&full_key))
                    .map(crate::world::loot::LootTableHandle::Static)
            },
            |server| server.datapack_manager.get_loot_table(key),
        )
    }

    pub fn generate_loot(&self, loot_table: String) {
        let loot_event =
            crate::plugin::api::events::world::loot_generate::LootGenerateEvent::new(loot_table);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, loot_event);
        }
    }
}

impl BlockAccessor for World {
    fn moving_piston_collision_shapes(&self, pos: &BlockPos) -> Vec<BoundingBox> {
        Self::moving_piston_collision_shapes(self, pos)
    }

    fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_state_id_if_loaded(position)
            .map_or(&Block::AIR, Block::from_state_id)
    }
    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        self.get_block_state_id_if_loaded(position)
            .map_or(Block::AIR.default_state, BlockState::from_id)
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        let id = self
            .get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id);
        BlockState::from_id_with_block(id)
    }
}

fn bedrock_block_breaking_rate(speed: f32) -> i32 {
    (speed.clamp(0.0, 1.0) * f32::from(u16::MAX)) as i32
}

/// Fixed radius-8 spawning footprint around every player that loads chunks,
/// independent of simulation distance.
fn natural_spawn_chunk_count(player_chunks: impl Iterator<Item = Vector2<i32>>) -> i32 {
    let offsets =
        pumpkin_data::chunk_view_lut::get_chebyshev_square(natural_spawner::SPAWN_DISTANCE_CHUNK);
    let mut chunks = FxHashSet::default();
    for center in player_chunks {
        for &(dx, dz) in offsets {
            chunks.insert(center.add_raw(i32::from(dx), i32::from(dz)));
        }
    }
    chunks.len() as i32
}

#[derive(Default)]
struct NaturalSpawnChunkCache {
    player_chunks: Vec<Vector2<i32>>,
    count: i32,
}

impl NaturalSpawnChunkCache {
    fn count(&mut self, mut player_chunks: Vec<Vector2<i32>>) -> i32 {
        player_chunks.sort_unstable_by_key(|pos| (pos.x, pos.y));
        player_chunks.dedup();
        if self.player_chunks != player_chunks {
            self.count = natural_spawn_chunk_count(player_chunks.iter().copied());
            self.player_chunks = player_chunks;
        }
        self.count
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

impl ChunkSaveHook for World {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool) {
        self.sync_block_entities_to_chunk(chunk, unloading);
    }

    fn finalize_generation(
        self: Arc<Self>,
        chunk: &SyncEntityChunk,
        generated: Vec<GeneratedEntity>,
    ) -> std::io::Result<Vec<NbtCompound>> {
        self.prepare_generated_entities(chunk, generated)
            .map(|prepared| {
                let (kind, entity) = prepared.ok_or_else(|| {
                    std::io::Error::other(format!(
                        "Invalid generated entity in chunk ({}, {})",
                        chunk.x, chunk.z
                    ))
                })?;
                // The world has stopped. Save new mounts and riders without registering them.
                let root = entity
                    .get_mob()
                    .and_then(|mob| mob.get_mob_entity().take_pending_vehicle())
                    .filter(|mount| {
                        self.get_entity_by_id(mount.get_entity().entity_id)
                            .is_none()
                    });
                if let Some(mount) = &root {
                    mount
                        .get_entity()
                        .add_passenger_silently(mount.clone(), entity.clone());
                }
                for vehicle in root.iter().chain(std::iter::once(&entity)) {
                    if let Some(mob) = vehicle.get_mob() {
                        for rider in mob.get_mob_entity().take_pending_riders() {
                            vehicle
                                .get_entity()
                                .add_passenger_silently(vehicle.clone(), rider);
                        }
                    }
                }
                let mut record = NbtCompound::new();
                root.as_ref().unwrap_or(&entity).write_nbt(&mut record);
                // Defer the cancellable event until activation, even for a mounted spawn.
                if matches!(kind, GenerationSpawn::Structure { .. }) {
                    record.put_uuid(
                        Self::PENDING_STRUCTURE_SPAWN,
                        entity.get_entity().entity_uuid,
                    );
                }
                Ok(record)
            })
            .collect()
    }

    fn before_world_save(&self) {
        if let Err(error) = self.save_scoreboard() {
            warn!("Failed to save scoreboard: {error}");
        }
    }
}

impl World {
    pub(crate) fn save_scoreboard(&self) -> std::io::Result<()> {
        if self.dimension != Dimension::OVERWORLD {
            return Ok(());
        }
        let Some(server) = self.server.upgrade() else {
            return Ok(());
        };
        let root = &self.level.level_folder.root_folder;
        if *root != server.basic_config.get_world_path() {
            return Ok(());
        }
        let _save = self
            .scoreboard_save
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = self
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        snapshot.save(root)
    }
}

pub struct WorldPortal(pub Arc<World>);

// Pure Beauty :cap:
impl WorldPortalExt for WorldPortal {
    fn can_place_at(
        &self,
        block: &pumpkin_data::Block,
        state: &BlockState,
        block_accessor: &dyn BlockAccessor,
        block_pos: &BlockPos,
    ) -> bool {
        self.0.block_registry.can_place_at(
            None,
            None,
            block_accessor,
            None,
            block,
            state,
            block_pos,
            None,
            None,
        )
    }

    fn mirror(&self, block: &Block, state_id: BlockStateId, mirror: Mirror) -> &'static BlockState {
        self.0.block_registry.mirror(block, state_id, mirror)
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        self.0.block_registry.rotate(block, state_id, rotation)
    }

    fn generate_mob_spawns(
        &self,
        cache: &mut dyn GenerationCache,
        biome: &'static Biome,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Vec<pumpkin_world::generation::entity::GeneratedEntity> {
        natural_spawner::generate_mob_spawns(&self.0, cache, biome, chunk_x, chunk_z)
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

fn serialized_chunk(record: &NbtCompound) -> Option<ChunkPos> {
    let [x, _, z] = record.get_list("Pos")? else {
        return None;
    };
    Some(ChunkPos::new(
        pumpkin_util::math::get_section_cord(x.extract_double()?.floor() as i32),
        pumpkin_util::math::get_section_cord(z.extract_double()?.floor() as i32),
    ))
}

fn snapshot_records(groups: EntitySnapshots) -> FxHashMap<ChunkPos, Vec<NbtCompound>> {
    groups
        .into_iter()
        .map(|(pos, trees)| (pos, trees.into_iter().map(|(_, record)| record).collect()))
        .collect()
}

/// A live chunk's records were already spawned, so `fresh` replaces them. Otherwise the
/// records are the only copy of unspawned entities, so they stay and are only replaced by UUID.
fn merge_entity_records(data: &mut Vec<NbtCompound>, live: bool, fresh: Vec<NbtCompound>) {
    if live {
        *data = fresh;
        return;
    }

    merge_dormant_records(data, fresh, DormantUpdate::Snapshot);
}

enum DormantUpdate {
    Snapshot,
    Arrival,
}

fn merge_dormant_records(
    data: &mut Vec<NbtCompound>,
    fresh: Vec<NbtCompound>,
    update: DormantUpdate,
) {
    use pumpkin_world::level::EntityMove;

    if !data.is_empty()
        && data
            .iter()
            .chain(&fresh)
            .any(|record| record.get_list("Passengers").is_some())
    {
        let mut incoming = Vec::new();
        for record in &fresh {
            crate::data::player_server::vehicle_ids(record, &mut incoming);
        }
        let incoming: FxHashSet<_> = incoming.into_iter().collect();
        match update {
            // A snapshot replaces the whole previous tree, including discarded riders.
            DormantUpdate::Snapshot => EntityMove::remove_from(data, |id| incoming.contains(&id)),
            // A transfer only describes arrivals. Preserve former riders until
            // their own destination or removal has been committed.
            DormantUpdate::Arrival => EntityMove::remove_departures(data, &incoming),
        }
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
mod minecart_vehicle_tests;

#[cfg(test)]
pub(crate) mod vehicle_tests;

#[cfg(test)]
mod tests;
