use crate::block::blocks::infested::InfestedBlock;
use crate::block::entities::piston::PistonBlockEntity;
use crate::block::entities::{
    BlockEntity, block_entity_from_nbt, block_entity_path, has_unsaved_changes,
};
use crate::world::redstone::moving_blocks::MovingBlocks;
use crossbeam::channel::Receiver;
use dashmap::{DashMap, DashSet, mapref::entry::Entry};
use pumpkin_data::chunk::Biome;
use pumpkin_data::item::{BedrockItem, BedrockItemVersion};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::poi_type::PoiType;
use pumpkin_protocol::bedrock::client::item_registry::{CItemRegistry, ItemData};
use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
use pumpkin_protocol::bedrock::client::{
    CBiomeDefinitionList, CJigsawStructureData, CVoxelShapes, block_actor_data::CBlockActorData,
};
use pumpkin_protocol::bedrock::network_item::NetworkItemDescriptor;
use pumpkin_protocol::codec::data_component::data_to_proto_sound;
use pumpkin_world::generation::generator::WorldGenerator;
use pumpkin_world::generation::proto_chunk::GenerationCache;
use pumpkin_world::poi::{PoiStorage, SectionPos};
use pumpkin_world::world_info::data_files::{read_forced_chunks, read_raids};
use rayon::prelude::*;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, RwLock, Weak};
use std::{collections::HashMap, sync::atomic::Ordering};
use tracing::{debug, error, info, trace, warn};

mod active_chunks;
pub mod brightness;
pub mod chunker;
mod entity_index;
pub(crate) use entity_index::EntityIndex;
pub mod cat_spawner;
pub mod entity_islands;
pub mod explosion;
pub mod game_event;
pub mod generation_cache;
pub mod loot;
pub mod map;
mod neighbor_updater;
pub mod patrol_spawner;
pub mod phantom_spawner;
pub mod poi_scan;
pub mod portal;
pub mod raid;
pub mod random_sequences;
pub mod redstone;
pub mod sleep_status;
pub mod stopwatches;
pub mod time;
pub(crate) mod vibration;
pub mod village_siege;
pub mod wandering_trader_spawner;

use crate::block::RandomTickArgs;
use crate::world::chunker::is_within_chebyshev_distance;
use crate::{block::BlockEvent, entity::item::ItemEntity};
use crate::{
    block::{
        registry::BlockRegistry,
        {OnNeighborUpdateArgs, OnScheduledTickArgs},
    },
    command::client_suggestions,
    entity::{
        Entity, EntityBase, RemovalReason,
        player::Player,
        r#type::{load_entity_from_nbt, load_static_entity_from_nbt, self_and_passengers},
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
use active_chunks::{ActiveChunkTracker, ActivePlayerArea};
use arc_swap::ArcSwap;
use border::Worldborder;
use bytes::BufMut;
pub use explosion::{
    BlockInteraction, DefaultExplosionDamageCalculator, Explosion, ExplosionDamageCalculator,
    ExplosionInteraction, SimpleExplosionDamageCalculator,
};
use pumpkin_config::BasicConfiguration;
use pumpkin_data::block_properties::{blocks_movement, is_air};
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::MobCategory;
use pumpkin_data::fluid::FluidState;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_data::noise_settings::NoiseSettings;
use pumpkin_data::{
    Block, BlockStateId,
    entity::{EntityStatus, EntityType},
    fluid::Fluid,
    item_stack::ItemStack,
    particle::Particle,
    sound::{Sound, SoundCategory},
    world::{RAW, WorldEvent},
};
use pumpkin_data::{BlockDirection, BlockState, HorizontalFacingExt, translation};
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::{compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use pumpkin_protocol::bedrock::client::set_actor_data::{
    CCreakingPropertySchema, CSetActorData, PropertySyncData,
};
use pumpkin_protocol::bedrock::client::start_game::{
    BlockProperty, CStartGame, ServerTelemetryData,
};
use pumpkin_protocol::java::client::play::{
    CBlockUpdate, CDisguisedChatMessage, CExplosion, CRespawn, CSetBlockDestroyStage, CWorldEvent,
    PlayerSpawnData,
};
use pumpkin_protocol::java::client::play::{
    CPlayerSpawnPosition, CRecipeBookAdd, CRecipeBookSettings, CSystemChatMessage,
};
use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
use pumpkin_protocol::{
    BClientPacket, ClientPacket, IdOr, SoundEvent,
    bedrock::{
        client::{
            block_event::CBlockEvent as CBedrockBlockEvent,
            creative_content::{
                CCreativeContent, CreativeCategory, CreativeGroupInfoPayload,
                CreativeItemEntryPayload,
            },
            level_sound_event::CLevelSoundEvent,
            player_list::CPlayerList,
            remove_actor::CRemoveActor,
            start_game::{Experiments, GamePublishSetting, LevelSettings},
            update_attributes::{AttributeData, CUpdateAttributes},
        },
        server::{
            actor_event::{ActorEventID, SActorEvent},
            text::SText,
        },
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    java::{
        self,
        client::play::{
            CBlockEntityData, CDamageEvent, CEntityStatus, CGameEvent, CLogin, CMultiBlockUpdate,
            CPlayerInfoUpdate, CRemoveEntities, CRemovePlayerInfo, CSetSelectedSlot, CSoundEffect,
            GameEvent, InitChat, PlayerAction, PlayerInfoFlags,
        },
        server::play::SChatMessage,
    },
};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{
        CBlockEvent, CParticle, CRemoveMobEffect, CSetEquipment, CUpdateMobEffect,
    },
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
    random::{RandomImpl, get_seed, legacy_rand::LegacyRand, xoroshiro128::Xoroshiro},
};
use pumpkin_world::world::{GetBlockError, WorldPortalExt};
use pumpkin_world::{
    CURRENT_BEDROCK_MC_VERSION, biome,
    chunk::{block_entity_type_name, io::Dirtiable, palette::bedrock_water_state},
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
pub mod custom_bossbar;
pub mod dragon_fight;
pub mod end_podium;
pub mod entity_tracker;
pub mod environment;
#[cfg(test)]
mod late_peaceful_tests;
pub mod natural_spawner;
mod player_touch;
#[cfg(test)]
mod tnt_bench;
pub(crate) use player_touch::pickup_area;
pub mod scoreboard;
pub mod weather;

pub use environment::EnvironmentAttributes;
pub use pumpkin_data::environment_attribute::{Activity, MoonPhase};

use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::plugin::api::events::{Cancellable, Payload};
use crate::world::natural_spawner::{SpawnState, spawn_for_chunk};
use crate::world::player_touch::{pickup_body, touch_entities};
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::effect::StatusEffect;
use pumpkin_world::chunk::ChunkHeightmapType::{self, MotionBlocking, WorldSurface};
use uuid::Uuid;
use weather::Weather;

pub(crate) const MAX_LIGHT_LEVEL: u8 = 15;
pub(crate) const POI_TYPE_TEST_INSTANCE: &str = "minecraft:test_instance";
const LIGHTNING_ROD_SEARCH_RADIUS: i32 = 128;
/// How far a world event reaches, in blocks.
const WORLD_EVENT_RANGE: f64 = 64.0;
/// How far from a player a global world event is placed at most, in blocks.
const GLOBAL_EVENT_DISTANCE: f64 = 32.0;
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

fn tick_passengers(vehicle: &dyn EntityBase, ticking: &FxHashSet<i32>, server: &Server) {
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
        if passenger.get_player().is_some() {
            // Players already ran their gameplay tick in the player phase.
            crate::entity::position_rider(vehicle, passenger.as_ref());
        } else {
            let active = ticking.contains(&rider.entity_id);
            if active {
                tick_entity(passenger.as_ref(), server);
                if rider.is_removed() {
                    continue;
                }
            }
            crate::entity::ride_tick(passenger.as_ref());
            if !active {
                // Keep positioning inactive riders without ticking their subtree.
                crate::entity::ride_tick_riders(passenger.as_ref());
                continue;
            }
        }
        tick_passengers(passenger.as_ref(), ticking, server);
    }
}

use rustc_hash::{FxHashMap, FxHashSet};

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

pub(crate) enum BlockEntityLookup {
    Unloaded,
    Loaded(Option<Arc<dyn BlockEntity>>),
}

struct SkullRecord {
    raw: NbtCompound,
    custom: Option<NbtCompound>,
}

impl SkullRecord {
    fn restore(mut self, entity: &dyn BlockEntity) -> (NbtCompound, Option<NbtCompound>) {
        // Preserve foreign fields without reviving optional fields cleared since the last save.
        for key in crate::block::entities::skull::SkullBlockEntity::MODELED_FIELDS
            .into_iter()
            .chain(["PumpkinCustomData", "BukkitValues"])
        {
            self.raw.child_tags.remove(key);
        }
        entity.write_internal(&mut self.raw);
        if let Some(data) = &self.custom {
            self.raw.put_compound("PumpkinCustomData", data.clone());
        }
        (self.raw, self.custom)
    }
}

enum BlockEntityWrite {
    IfChanged,
    Ensure,
    Template(Option<NbtCompound>),
}

enum BlockEntityMode<'a> {
    Existing,
    Immediate {
        rebuilt_chest: &'a mut Option<BlockStateId>,
    },
    Activate {
        from_template: bool,
        rebuilt_chest: &'a mut Option<BlockStateId>,
    },
}

pub(crate) struct BlockPlacement {
    previous: BlockStateId,
    pub(crate) entity: Option<Arc<dyn BlockEntity>>,
}

struct BlockStateChange {
    rebuilt_chest: bool,
    previous: BlockStateId,
    outgoing_entity: Option<Arc<dyn BlockEntity>>,
    placed_entity: Option<Arc<dyn BlockEntity>>,
}

#[derive(Clone, Copy)]
enum BlockEntityRegistration<'a> {
    Add,
    Vacant,
    Replace(&'a Arc<dyn BlockEntity>),
    Restore {
        previous: Option<&'a Arc<dyn BlockEntity>>,
        nbt: &'a NbtCompound,
    },
}

/// Represents a Minecraft world, containing entities, players, and the underlying level data.
///
/// Each dimension (Overworld, Nether, End) typically has its own `World`.
///
/// **Key Responsibilities:**
///
/// - Manages the `Level` instance for handling chunk-related operations.
/// - Stores and tracks active `Player` entities within the world.
/// - Provides a central hub for interacting with the world's entities and environment.
struct PendingPortalTeleport {
    entity_id: i32,
    cause: TeleportCause,
    transition: portal::TeleportTransition,
}

#[repr(C)]
pub struct World {
    /// Represents the World's Unique Identifier
    pub uuid: Uuid,
    /// The underlying level, responsible for chunk management and terrain generation.
    pub level: Arc<Level>,
    pub level_info: Arc<ArcSwap<LevelData>>,
    pub(crate) metadata_save: Arc<std::sync::Mutex<()>>,
    /// A map of active players within the world, keyed by their unique UUID.
    pub players: ArcSwap<Vec<Arc<Player>>>,
    /// Players watching the end credits after leaving this world through the End's exit
    /// portal. Like vanilla `removePlayerImmediately` they are out of the level (not
    /// ticked, tracked or counted here) but still online, so the server finds them.
    pub players_in_credits: ArcSwap<Vec<Arc<Player>>>,
    /// A map of active entities within the world, keyed by their unique UUID.
    /// This does not include players.
    pub entities: ArcSwap<Vec<Arc<dyn EntityBase>>>,
    pub(crate) entity_index: Arc<EntityIndex>,
    island_schedule: std::sync::Mutex<entity_islands::Schedule>,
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
    sleep_status: std::sync::Mutex<sleep_status::SleepStatus>,
    /// Block Behaviour
    pub block_registry: Arc<BlockRegistry>,
    pub server: Weak<Server>,
    synced_block_event_queue: std::sync::Mutex<Vec<BlockEvent>>,
    handling_tick: std::sync::atomic::AtomicBool,
    /// Block ticks drained for the current tick that have not yet run (vanilla `LevelTicks.toRunThisTickSet`).
    pending_block_ticks_this_tick: DashSet<(BlockPos, pumpkin_data::BlockId)>,
    /// A map of unsent block changes, keyed by block position.
    unsent_block_changes: std::sync::Mutex<HashMap<BlockPos, BlockStateId>>,
    /// Persisted vanilla POI storage for portals, test controllers, and other block POIs.
    pub portal_poi: std::sync::Mutex<portal::PortalPoiStorage>,
    pending_portal_teleports: crossbeam::queue::SegQueue<PendingPortalTeleport>,
    pending_mounts: crossbeam::queue::SegQueue<(i32, Uuid)>,
    poi_chunk_receiver: std::sync::Mutex<Receiver<(ChunkPos, Weak<ChunkData>)>>,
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
    /// End Dragon fight manager (only present in `THE_END` dimension).
    pub dragon_fight: Option<std::sync::Mutex<dragon_fight::DragonFight>>,
    pub spawn_state: ArcSwap<SpawnState>,
    natural_spawn_chunk_cache: std::sync::Mutex<NaturalSpawnChunkCache>,
    pub active_chunks: RwLock<Arc<FxHashSet<Vector2<i32>>>>,
    pub(crate) navigation_change_sequence: std::sync::atomic::AtomicU64,
    /// Entities spawned by ticking entities, with their sequential order.
    tick_spawns: std::sync::Mutex<Vec<(u64, i32)>>,
    active_chunk_tracker: std::sync::Mutex<ActiveChunkTracker>,
    pending_forced_entity_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    pending_raid_entity_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    pub forced_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// `GameTest` force leases, separate from persistent `/forceload` chunks.
    pub(crate) game_test_forced_chunks: std::sync::Mutex<FxHashMap<Vector2<i32>, usize>>,
    /// Block entities indexed by chunk, so ticking only visits the currently
    /// active chunks instead of scanning every loaded block entity each tick.
    pub block_entities: DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>>,
    /// Moving blocks, for their tick order and collisions.
    pub(crate) moving_blocks: redstone::moving_blocks::MovingBlocks,
    pending_block_entity_migrations: crossbeam::queue::SegQueue<Vector2<i32>>,
    wet_vein_retries: crossbeam::queue::SegQueue<ChunkPos>,
    /// Persistent custom data for the world (matching Bukkit's `PersistentDataHolder`)
    pub custom_data: std::sync::Mutex<NbtCompound>,
    /// Persistent custom data for block entities at specific positions
    pub custom_block_entity_data: DashMap<BlockPos, NbtCompound>,
    pub(crate) encoded_chunk_cache: DashMap<Vector2<i32>, crate::net::chunk_sender::EncodedChunk>,
    /// Entity tracker responsible for tracking entity visibility and sending delta/status packets to watchers.
    pub entity_tracker: entity_tracker::EntityTracker,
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

impl World {
    const TAB_LIST_ADD_FLAGS: u8 = PlayerInfoFlags::ADD_PLAYER.bits()
        | PlayerInfoFlags::UPDATE_LISTED.bits()
        | PlayerInfoFlags::UPDATE_GAME_MODE.bits()
        | PlayerInfoFlags::UPDATE_LATENCY.bits()
        | PlayerInfoFlags::UPDATE_DISPLAY_NAME.bits()
        | PlayerInfoFlags::UPDATE_LIST_PRIORITY.bits()
        | PlayerInfoFlags::UPDATE_HAT.bits();

    #[must_use]
    pub fn is_flat(&self) -> bool {
        // Vanilla ServerLevel.isFlat uses the Overworld generator for every dimension.
        let overworld_id = Dimension::OVERWORLD.minecraft_name;
        if let Some(server) = self.server.upgrade()
            && let Some(overworld) = server
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == overworld_id)
        {
            return matches!(
                overworld.level.world_gen().as_ref(),
                WorldGenerator::Flat(_)
            );
        }
        if self.dimension.minecraft_name == overworld_id {
            return matches!(self.level.world_gen().as_ref(), WorldGenerator::Flat(_));
        }
        self.level_info
            .load()
            .world_gen_settings
            .dimensions
            .get(overworld_id)
            .is_some_and(|dimension| dimension.generator.generator_type == "minecraft:flat")
    }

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

    #[must_use]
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
        let custom_data_path = folder.root_folder.join("pumpkin_custom_data.nbt");
        let custom_data = if custom_data_path.exists()
            && let Ok(bytes) = std::fs::read(&custom_data_path)
            && let Ok(nbt) = pumpkin_nbt::Nbt::read_unnamed(
                &mut pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut std::io::Cursor::new(
                    bytes,
                )),
            ) {
            nbt.root_tag
        } else {
            NbtCompound::new()
        };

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

        Self {
            uuid: Uuid::new_v4(),
            level,
            level_info,
            metadata_save: Arc::default(),
            players: ArcSwap::new(Arc::new(Vec::new())),
            players_in_credits: ArcSwap::new(Arc::new(Vec::new())),
            entities: ArcSwap::new(Arc::new(Vec::new())),
            entity_index: Arc::default(),
            island_schedule: std::sync::Mutex::default(),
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
            sleep_status: std::sync::Mutex::new(sleep_status::SleepStatus::default()),
            block_registry,
            sea_level: generation_settings.sea_level,
            min_y: i32::from(generation_settings.shape.min_y),
            synced_block_event_queue: std::sync::Mutex::new(Vec::new()),
            handling_tick: std::sync::atomic::AtomicBool::new(false),
            pending_block_ticks_this_tick: DashSet::new(),
            unsent_block_changes: std::sync::Mutex::new(HashMap::new()),
            portal_poi: std::sync::Mutex::new(portal_poi),
            pending_portal_teleports: crossbeam::queue::SegQueue::new(),
            pending_mounts: crossbeam::queue::SegQueue::new(),
            poi_chunk_receiver: std::sync::Mutex::new(poi_chunk_receiver),
            wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner::default(),
            patrol_spawner: patrol_spawner::PatrolSpawner::default(),
            phantom_spawner: phantom_spawner::PhantomSpawner::default(),
            cat_spawner: cat_spawner::CatSpawner::default(),
            village_siege: village_siege::VillageSiege::default(),
            raids: std::sync::Mutex::new(raids),
            raids_tick_lock: std::sync::Mutex::new(()),
            dimension_data_save_lock: tokio::sync::Mutex::new(()),
            dragon_fight,
            spawn_state: ArcSwap::new(Arc::new(SpawnState::empty())),
            natural_spawn_chunk_cache: std::sync::Mutex::new(NaturalSpawnChunkCache::default()),
            active_chunks: RwLock::new(Arc::default()),
            navigation_change_sequence: std::sync::atomic::AtomicU64::new(0),
            tick_spawns: std::sync::Mutex::new(Vec::new()),
            active_chunk_tracker: std::sync::Mutex::new(ActiveChunkTracker::default()),
            pending_forced_entity_chunks: std::sync::Mutex::new(FxHashSet::default()),
            pending_raid_entity_chunks: std::sync::Mutex::new(FxHashSet::default()),
            forced_chunks: std::sync::Mutex::new(forced_chunks),
            game_test_forced_chunks: std::sync::Mutex::new(FxHashMap::default()),
            server,
            block_entities: DashMap::new(),
            moving_blocks: redstone::moving_blocks::MovingBlocks::default(),
            pending_block_entity_migrations: crossbeam::queue::SegQueue::new(),
            wet_vein_retries: crossbeam::queue::SegQueue::new(),
            custom_data: std::sync::Mutex::new(custom_data),
            custom_block_entity_data: DashMap::new(),
            encoded_chunk_cache: DashMap::new(),
            entity_tracker: entity_tracker::EntityTracker::new(),
        }
    }

    fn finish_sculk_veins(self: &Arc<Self>, loaded: &FxHashSet<ChunkPos>) {
        if loaded.is_empty() && self.wet_vein_retries.is_empty() {
            return;
        }
        let Some(water) = self.block_registry.get_pumpkin_fluid(Fluid::WATER.id) else {
            return;
        };
        let mut owners = FxHashSet::default();
        // Drain before processing, so a competing writer costs at most one retry per tick.
        while let Some(owner) = self.wet_vein_retries.pop() {
            owners.insert(owner);
        }
        for pos in loaded {
            for x in pos.x - 1..=pos.x + 1 {
                for z in pos.y - 1..=pos.y + 1 {
                    owners.insert(ChunkPos::new(x, z));
                }
            }
        }
        for owner in owners {
            if let Some(chunk) = self.level.read_chunk_sync(&owner, Arc::clone) {
                self.finish_chunk_veins(&chunk, |pos| {
                    water.on_scheduled_tick(self, &Fluid::WATER, &pos);
                });
            }
        }
    }

    fn finish_chunk_veins(self: &Arc<Self>, chunk: &Arc<ChunkData>, tick_water: impl Fn(BlockPos)) {
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        // Skip the common case without a reservation. The tick and /forceload
        // can both consume load notices, so only copy the queue under reservation.
        let data = || {
            chunk
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if !data().child_tags.contains_key(VeinRules::PENDING_VEINS) {
            return;
        }
        let Some(_owner) = self.level.reserve_vein_owner(chunk) else {
            // Another flow may be using this owner as its outlet.
            self.wet_vein_retries.push(ChunkPos::new(chunk.x, chunk.z));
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
            self.wet_vein_retries.push(pos.chunk_position());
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
            self.wet_vein_retries.push(pos.chunk_position());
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
    #[expect(
        clippy::too_many_lines,
        reason = "active chunk tracking combines players and force tickets"
    )]
    pub fn update_active_chunks(self: &Arc<Self>) {
        let sim_dist = self.server.upgrade().map_or(16, |s| {
            s.advanced_config.networking.java.simulation_distance.get()
        }) as i32;
        let players = self.players.load();
        let mut forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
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
            tracker.update_player(
                id,
                ActivePlayerArea {
                    center: player.get_entity().chunk_pos.load(),
                    simulation_distance: sim_dist,
                },
                Arc::make_mut(&mut active_chunks),
                &mut newly_active,
            );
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
        tracker.sync_forced_chunks(
            &forced_chunks,
            Arc::make_mut(&mut active_chunks),
            &mut newly_active,
        );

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
        let mut pending_migrations = FxHashSet::default();
        while let Some(pos) = self.pending_block_entity_migrations.pop() {
            pending_migrations.insert(pos);
        }
        for pos in pending_migrations {
            if active_chunks.contains(&pos) && self.level.is_chunk_loaded(&pos) {
                migrations.push(pos);
            }
        }
        drop(active_chunks);
        drop(tracker);
        let spawnable_chunks = self.count_natural_spawn_chunks(
            players
                .iter()
                .filter(|player| spectators_generate_chunks || !player.is_spectator())
                .map(|player| player.get_entity().chunk_pos.load()),
        );
        for pos in &migrations[..activated] {
            let Some((scheduled, unchecked)) = self.level.read_chunk_sync(pos, |chunk| {
                crate::block::entities::creaking_heart::recover_generated_hearts(chunk)
            }) else {
                continue;
            };
            if scheduled {
                self.level.chunks_with_scheduled_ticks.insert(*pos);
            }
            // A chunk can unload after the scheduler drained its check but before dispatch.
            for heart in unchecked {
                crate::block::blocks::creaking_heart::CreakingHeartBlock::restore_support_check(
                    self, heart,
                );
            }
        }
        for pos in migrations {
            self.migrate_pending_block_entities(pos);
        }
        // Legacy recovery can create missing test instance records.
        for &pos in &loaded_for_poi {
            self.index_test_instance_pois(pos);
        }
        // A newly loaded neighbor can unblock a pending fluid tick even outside
        // simulation distance. No tracker or chunk guard may span fluid callbacks.
        self.finish_sculk_veins(&loaded_for_poi);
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
                    let chunk = world.level.get_entity_chunk(pos).await;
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
                        || world.dragon_fight.as_ref().is_some_and(|fight| {
                            let fight = fight
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            fight.has_players() && fight.arena_chunks().any(|chunk| chunk == pos)
                        });
                    if still_forced {
                        world.activate_entity_chunk(&chunk);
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

        self.spawn_state.store(Arc::new(SpawnState::new(
            spawnable_chunks,
            &self.entities,
            self,
        )));
    }

    fn process_poi_chunks(&self) {
        let mut chunks = Vec::new();
        if let Ok(receiver) = self.poi_chunk_receiver.try_lock() {
            for _ in 0..poi_scan::MAX_CHUNKS_PER_TICK {
                let Ok((_, chunk)) = receiver.try_recv() else {
                    break;
                };
                if let Some(chunk) = chunk.upgrade() {
                    chunks.push(chunk);
                }
            }
        }
        if chunks.is_empty() {
            return;
        }
        let mut storage = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for chunk in chunks {
            poi_scan::scan_chunk(&mut storage, &chunk);
        }
    }

    fn count_natural_spawn_chunks(&self, player_chunks: impl Iterator<Item = Vector2<i32>>) -> i32 {
        self.natural_spawn_chunk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count(player_chunks.collect())
    }

    pub fn get_lighting_config(&self) -> LightingEngineConfig {
        self.server
            .upgrade()
            .map(|s| s.advanced_config.world.lighting)
            .unwrap_or_default()
    }

    /// Get the world folder name (e.g., `world`, `world_nether`, `world_the_end`).
    /// Falls back to "world" if the name cannot be determined.
    pub fn get_world_name(&self) -> &str {
        self.level
            .level_folder
            .root_folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("world")
    }

    /// Returns the configured shared world spawn block position and rotation.
    #[must_use]
    pub fn get_spawn_location(&self) -> (BlockPos, f32, f32) {
        let level_info = self.level_info.load();
        (
            BlockPos::new(level_info.spawn_x, level_info.spawn_y, level_info.spawn_z),
            level_info.spawn_yaw,
            level_info.spawn_pitch,
        )
    }

    #[must_use]
    pub fn is_in_spawn_protection(&self, player: &Player, position: &BlockPos) -> bool {
        let level_info = self.level_info.load();
        if level_info.spawn_dimension != self.dimension.minecraft_name {
            return false;
        }

        if player.permission_lvl.load() == pumpkin_util::permission::PermissionLvl::Four {
            return false;
        }

        let Some(server) = self.server.upgrade() else {
            return false;
        };

        let radius = server.basic_config.spawn_protection;
        if radius == 0 {
            return false;
        }

        let radius = i32::try_from(radius).unwrap_or(i32::MAX);
        let dx = (level_info.spawn_x - position.0.x).abs();
        let dz = (level_info.spawn_z - position.0.z).abs();

        dx <= radius && dz <= radius
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let result = self.save_for_shutdown().await;
        self.close_storage().await;
        result
    }

    pub(crate) async fn save_for_shutdown(&self) -> Result<(), String> {
        self.save_forced_chunks().await;
        // A disabled fight has no state to flush. Preserve its unreadable file on unload.
        self.write_dimension_data(true).await
    }

    pub(crate) async fn close_storage(&self) {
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

        self.level.shutdown().await;
    }

    pub(crate) fn queue_portal_teleport(
        &self,
        entity_id: i32,
        cause: TeleportCause,
        transition: portal::TeleportTransition,
    ) {
        self.pending_portal_teleports.push(PendingPortalTeleport {
            entity_id,
            cause,
            transition,
        });
    }

    pub(crate) fn queue_pending_mount(&self, vehicle_id: i32, player_uuid: Uuid) {
        self.pending_mounts.push((vehicle_id, player_uuid));
    }

    fn drain_pending_portal_teleports(self: &Arc<Self>) {
        while let Some(pending) = self.pending_portal_teleports.pop() {
            let Some(entity_arc) = self.get_entity_by_id(pending.entity_id) else {
                continue;
            };
            Entity::complete_portal_teleport(self, &entity_arc, pending.cause, pending.transition);
        }
        while let Some((vehicle_id, player_uuid)) = self.pending_mounts.pop() {
            let Some(vehicle) = self.get_entity_by_id(vehicle_id) else {
                continue;
            };
            let Some(player) = self.get_player_by_uuid(player_uuid) else {
                continue;
            };
            if vehicle.get_entity().is_removed()
                || player.get_entity().is_removed()
                || player.get_entity().has_vehicle()
                || !Arc::ptr_eq(&vehicle.get_entity().world.load(), self)
                || !Arc::ptr_eq(&player.get_entity().world.load(), self)
            {
                continue;
            }
            let player_entity: Arc<dyn EntityBase> = player;
            vehicle
                .get_entity()
                .add_passenger_forced(vehicle.clone(), player_entity);
        }
    }

    /// Writes `entities` into the saved data of the chunks they are in. A live chunk is
    /// rebuilt from scratch, so `snapshot_chunks` lists the live chunks that must be rewritten
    /// even when nothing is left in them; a chunk that never went live keeps its records.
    async fn save_entities_by_chunk(
        &self,
        entities: &[Arc<dyn EntityBase>],
        snapshot_chunks: impl IntoIterator<Item = Vector2<i32>>,
        unloading: bool,
    ) {
        let mut groups: FxHashMap<Vector2<i32>, (bool, Vec<NbtCompound>)> = FxHashMap::default();
        for entity in entities {
            let base_entity = entity.get_entity();
            if base_entity.is_removed() || is_saved_as_passenger(entity.as_ref()) {
                continue;
            }
            let mut nbt = NbtCompound::new();
            entity.write_nbt(&mut nbt);
            groups
                .entry(base_entity.chunk_pos.load())
                .or_default()
                .1
                .push(nbt);
        }
        for pos in snapshot_chunks {
            groups.entry(pos).or_default().0 = true;
        }

        for (pos, (was_live, records)) in groups {
            let chunk = if records.is_empty() {
                let Some(chunk) = self.level.get_entity_chunk_sync(&pos) else {
                    continue;
                };
                chunk
            } else {
                self.level.get_entity_chunk(pos).await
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
            merge_entity_records(&mut data, live && was_live, records);
            chunk.mark_dirty(true);
            if unloading {
                // The records are now authoritative, even while the chunk stays cached for I/O.
                chunk.live.store(false, Ordering::Release);
            }
        }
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
        let block_entities: Vec<Arc<dyn BlockEntity>> = {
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
                    has_unsaved_changes(be.as_ref(), saved) || {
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
                for entity in block_entities {
                    let pos = entity.get_position();
                    if live
                        .get(&pos)
                        .is_some_and(|current| Arc::ptr_eq(current, &entity))
                    {
                        live.remove(&pos);
                    }
                }
            }
            self.block_entities
                .remove_if(&chunk_pos, |_, entities| entities.is_empty());
        }
    }

    /// Refreshes the saved records from the live entities before saving the chunk.
    fn save_block_entities(&self, chunk_pos: Vector2<i32>) {
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            self.sync_block_entities_to_chunk(chunk, false);
        });
    }

    /// Broadcasts an entity status update / event to all players tracking the specified entity,
    /// and to the entity itself if it is a player.
    /// Matching Vanilla's `ServerLevel.broadcastEntityEvent(entity, event)`.
    pub fn broadcast_entity_event(
        &self,
        entity: &Entity,
        java_status: EntityStatus,
        bedrock_status: ActorEventID,
    ) {
        let je_packet = CEntityStatus::new(entity.entity_id, java_status as i8);
        if bedrock_status == ActorEventID::None {
            self.send_to_tracking_players_and_self(entity, &je_packet);
        } else {
            let be_packet = SActorEvent {
                target_runtime_id: VarULong(entity.entity_id as u64),
                event_id: bedrock_status,
                data: VarInt(0),
                fire_at_position: None,
            };
            self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
        }
    }

    /// Broadcasts a damage event to all players tracking the specified entity,
    /// and to the entity itself if it is a player.
    /// Matching Vanilla's `ServerLevel.broadcastDamageEvent(entity, source)`.
    pub fn broadcast_damage_event(
        &self,
        entity: &Entity,
        damage_type_id: i32,
        source_entity_id: Option<i32>,
        cause_entity_id: Option<i32>,
        position: Option<Vector3<f64>>,
    ) {
        let je_packet = CDamageEvent::new(
            entity.entity_id.into(),
            damage_type_id.into(),
            cause_entity_id.map(Into::into),
            source_entity_id.map(Into::into),
            position,
        );
        self.send_to_tracking_players_and_self(entity, &je_packet);
    }

    /// Sends an entity status update to all players tracking the specified entity.
    pub fn send_entity_status(
        &self,
        entity: &Entity,
        java_status: EntityStatus,
        bedrock_status: ActorEventID,
    ) {
        self.broadcast_entity_event(entity, java_status, bedrock_status);
    }

    pub fn send_remove_mob_effect(&self, entity: &Entity, effect_type: &'static StatusEffect) {
        let je_packet =
            CRemoveMobEffect::new(entity.entity_id.into(), VarInt(i32::from(effect_type.id)));

        let be_packet = pumpkin_protocol::bedrock::client::CMobEffect {
            target_runtime_id: VarULong(entity.entity_id as u64),
            event_id: pumpkin_protocol::bedrock::client::CMobEffect::EVENT_REMOVE,
            effect_id: VarInt(effect_type.to_bedrock_id()),
            effect_amplifier: VarInt(0),
            show_particles: false,
            effect_duration_ticks: VarInt(0),
            tick: VarULong(0),
            ambient: false,
        };
        self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
    }

    // TODO: unused; use `effect::effect_update_packets` or remove it.
    pub fn send_add_mob_effect(&self, entity: &Entity, effect: &pumpkin_data::potion::Effect) {
        let mut flags: i8 = 0;
        if effect.ambient {
            flags |= 0x01;
        }
        if effect.show_particles {
            flags |= 0x02;
        }
        if effect.show_icon {
            flags |= 0x04;
        }

        let je_packet = CUpdateMobEffect::new(
            VarInt(entity.entity_id),
            VarInt(i32::from(effect.effect_type.id)),
            VarInt(i32::from(effect.amplifier)),
            VarInt(effect.duration),
            flags,
        );

        let be_packet = pumpkin_protocol::bedrock::client::CMobEffect {
            target_runtime_id: VarULong(entity.entity_id as u64),
            event_id: pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD,
            effect_id: VarInt(effect.effect_type.to_bedrock_id()),
            effect_amplifier: VarInt(i32::from(effect.amplifier)),
            show_particles: effect.show_particles,
            effect_duration_ticks: VarInt(effect.duration),
            tick: VarULong(0),
            ambient: effect.ambient,
        };

        self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
    }

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, entity: &Entity, packet: &P) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players(packet, self);
        }
    }

    pub fn send_to_tracking_players_bedrock<P: BClientPacket + Sync>(
        &self,
        entity: &Entity,
        packet: &P,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_bedrock(packet, self);
        }
    }

    pub fn send_to_tracking_players_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_editioned(je_packet, be_packet, self);
        }
    }

    pub fn send_to_tracking_players_and_self<P: ClientPacket + Sync>(
        &self,
        entity: &Entity,
        packet: &P,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_and_self(packet, self);
        }
    }

    pub fn send_to_tracking_players_and_self_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
    >(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_and_self_editioned(je_packet, be_packet, self);
        } else if let Some(player) = self.get_player_by_id(entity.entity_id) {
            player.try_enqueue_packet_editioned(je_packet, be_packet);
        }
    }

    pub fn send_to_tracking_players_filtered<P: ClientPacket + Sync, F: Fn(&Player) -> bool>(
        &self,
        entity: &Entity,
        packet: &P,
        filter: F,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_filtered(packet, self, filter);
        }
    }

    pub fn send_to_tracking_players_filtered_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
        F: Fn(&Player) -> bool,
    >(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
        filter: F,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_filtered_editioned(je_packet, be_packet, self, filter);
        }
    }

    #[must_use]
    pub fn is_tracked_by_any_player(&self, entity: &Entity) -> bool {
        self.entity_tracker
            .is_tracked_by_any_player(entity.entity_id)
    }

    pub fn set_difficulty(&self, difficulty: Difficulty) {
        self.level_info.rcu(|current_info| {
            let mut new_info = (**current_info).clone();
            new_info.difficulty = difficulty;
            new_info
        });
    }

    pub fn get_game_rule(&self, rule: &GameRule) -> GameRuleValue<i64, bool> {
        let level_info = self.level_info.load();
        match level_info.game_rules.get(rule) {
            GameRuleValue::Int(v) => GameRuleValue::Int(*v),
            GameRuleValue::Bool(v) => GameRuleValue::Bool(*v),
        }
    }

    /// Vanilla `GameRules.set`. Returns whether `value` was applied.
    pub fn set_game_rule(&self, rule: &GameRule, value: GameRuleValue<i64, bool>) -> bool {
        let current_info = self.level_info.load();
        if !current_info.is_game_rule_enabled(rule) {
            warn!("Tried to set invalid game rule '{rule}' to value '{value}'");
            return false;
        }
        let mut new_info = (**current_info).clone();
        match (new_info.game_rules.get_mut(rule), value) {
            (GameRuleValue::Int(target), GameRuleValue::Int(val)) => {
                if rule
                    .int_bounds()
                    .is_some_and(|(min, max)| !(i64::from(min)..=i64::from(max)).contains(&val))
                {
                    warn!("Game rule {rule} value {val} is out of range");
                    return false;
                }
                *target = val;
            }
            (GameRuleValue::Bool(target), GameRuleValue::Bool(val)) => {
                *target = val;
            }
            _ => return false,
        }
        self.level_info.store(Arc::new(new_info));
        if *rule == GameRule::AdvanceTime {
            let level_time = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            level_time.send_time(self);
        }
        true
    }

    /// Returns true while the world is inside its scheduled-tick / block-event phase,
    /// matching vanilla `ServerLevel.isHandlingTick`.
    #[must_use]
    pub fn is_handling_tick(&self) -> bool {
        self.handling_tick.load(Ordering::Relaxed)
    }

    pub fn add_synced_block_event(&self, pos: BlockPos, r#type: u8, data: u8) {
        let mut queue = self
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.push(BlockEvent { pos, r#type, data });
    }

    pub fn flush_synced_block_events(self: &Arc<Self>) {
        // THIS IS IMPORTANT
        // it prevents deadlocks and also removes the need to wait for a lock when adding a new synced block
        let events = {
            let mut queue = self
                .synced_block_event_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *queue)
        };

        for event in events {
            let block = self.get_block(&event.pos);
            if !self.block_registry.on_synced_block_event(
                block,
                self,
                &event.pos,
                event.r#type,
                event.data,
            ) {
                continue;
            }
            let chunk_pos = event.pos.chunk_position();
            self.broadcast_to_chunk_editioned(
                chunk_pos,
                &CBlockEvent::new(
                    event.pos,
                    event.r#type,
                    event.data,
                    VarInt(block.id.as_u16() as i32),
                ),
                &CBedrockBlockEvent {
                    block_position: event.pos,
                    event_type: event.r#type.into(),
                    event_value: event.data.into(),
                },
            );
        }
    }

    pub fn broadcast_java_clients<'a, P: ClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a JavaClient>,
    ) {
        let mut packet_data = None;
        for recipient in recipients {
            let data = match &packet_data {
                Some(data) => data,
                None => {
                    match JavaClient::serialize_packet_for_version(packet, CURRENT_MC_VERSION) {
                        Ok(data) => packet_data.insert(data),
                        Err(pumpkin_protocol::ser::WritingError::UnsupportedVersion(_)) => return,
                        Err(err) => {
                            error!(
                                "Failed to serialize packet {} for version {:?}: {}",
                                std::any::type_name::<P>(),
                                CURRENT_MC_VERSION,
                                err
                            );
                            return;
                        }
                    }
                }
            };
            recipient.try_enqueue_packet(data.clone());
        }
    }

    pub(crate) fn broadcast_java_players<'a, P: ClientPacket>(
        packet: &P,
        players: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        Self::broadcast_java_clients(
            packet,
            players.filter_map(|player| match player.client.as_ref() {
                ClientPlatform::Java(java_client) => Some(java_client),
                ClientPlatform::Bedrock(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    fn broadcast_bedrock_grouped<'a, P: BClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a Arc<BedrockClient>>,
    ) {
        for recipient in recipients {
            match recipient.serialize_packet(packet) {
                Ok(packet_data) => recipient.try_enqueue_packet(packet_data),
                Err(err) => {
                    error!(
                        "Failed to serialize bedrock packet {}: {}",
                        std::any::type_name::<P>(),
                        err
                    );
                }
            }
        }
    }

    /// Broadcasts a packet to all connected players within the world.
    /// Please avoid this as we want to replace it with `broadcast_editioned`
    ///
    /// Sends the specified packet to every player currently logged in to the world.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_all<P: ClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(packet, players.iter());
    }

    pub fn broadcast_bedrock_all<P: BClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_bedrock_grouped(
            packet,
            players.iter().filter_map(|p| match p.client.as_ref() {
                ClientPlatform::Bedrock(be) => Some(be),
                ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    pub fn broadcast_system_message(&self, message: &TextComponent, overlay: bool) {
        let je_packet = CSystemChatMessage::new(message, overlay);
        let be_packet =
            Self::component_to_bedrock_text(message, pumpkin_util::translation::Locale::EnUs);
        self.broadcast_editioned(&je_packet, &be_packet);
    }

    pub(crate) fn component_to_bedrock_text(
        message: &TextComponent,
        locale: pumpkin_util::translation::Locale,
    ) -> SText<'static> {
        match &*message.0.content {
            pumpkin_util::text::TextContent::Translate {
                translate,
                bedrock_translate,
                with,
            } => {
                let key = bedrock_translate.as_deref().unwrap_or(translate.as_ref());
                if pumpkin_util::translation::has_bedrock_translation(key) {
                    let parameters = with
                        .iter()
                        .map(pumpkin_util::text::TextComponentBase::to_bedrock_string)
                        .collect();
                    SText::translation(message.0.to_bedrock_translation_message(key), parameters)
                } else {
                    SText::system_message(message.0.to_bedrock_legacy(locale))
                }
            }
            _ => SText::system_message(message.0.to_bedrock_legacy(locale)),
        }
    }

    pub fn broadcast_message(
        &self,
        message: &TextComponent,
        sender_name: &TextComponent,
        chat_type: u8,
        target_name: Option<&TextComponent>,
    ) {
        let be_packet = SText::new(message.clone().get_text(), sender_name.clone().get_text());
        let je_packet =
            CDisguisedChatMessage::new(message, (chat_type + 1).into(), sender_name, target_name);

        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::broadcast_editioned_to(&je_packet, &be_packet, players.iter().chain(credits.iter()));
    }

    // This should replace broadcast_packet_all at some point
    pub fn broadcast_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        Self::broadcast_editioned_to(je_packet, be_packet, self.players.load().iter());
    }

    pub(crate) fn broadcast_editioned_to<'a, J: ClientPacket, B: BClientPacket>(
        je_packet: &J,
        be_packet: &B,
        players: impl Iterator<Item = &'a Arc<Player>> + Clone,
    ) {
        Self::broadcast_java_players(je_packet, players.clone());
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.filter_map(|player| player.client.bedrock()),
        );
    }

    pub fn broadcast_chat_message(
        &self,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::send_chat_message_to(
            players.iter().chain(credits.iter()),
            message,
            is_filtered,
            sender_player,
            chat_type,
            sender_name,
            target_name,
        );
    }

    pub(crate) fn send_chat_message_to<'a>(
        players: impl Iterator<Item = &'a Arc<Player>>,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let tracked = crate::net::chat::OutgoingChatMessage::create(message.clone());
        let mut was_fully_filtered = false;

        for player in players {
            let filtered = is_filtered(player);
            tracked.send_to_player(player, filtered, chat_type, sender_name, target_name);
            was_fully_filtered |= filtered && message.is_fully_filtered();
        }

        if was_fully_filtered && let Some(sender) = sender_player {
            let filter_notice =
                TextComponent::translate(pumpkin_data::translation::java::CHAT_FILTERED_FULL, [])
                    .color_named(pumpkin_util::text::color::NamedColor::Red)
                    .italic();
            sender.send_system_message(&filter_notice);
        }
    }

    pub fn broadcast_secure_player_chat(
        &self,
        sender: &Arc<Player>,
        chat_message: &SChatMessage<'_>,
        decorated_message: &TextComponent,
    ) {
        let messages_sent: i32 = sender
            .chat_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messages_sent;
        let sender_last_seen = {
            let cache = sender
                .signature_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.last_seen.as_ref().to_vec()
        };

        let link = crate::net::chat::SignedMessageLink::new(
            messages_sent,
            sender.gameprofile.id,
            Uuid::nil(),
        );
        let signed_body = crate::net::chat::SignedMessageBody::new(
            chat_message.message.to_string(),
            chat_message.timestamp,
            chat_message.salt,
            sender_last_seen,
        );
        let player_chat_msg = crate::net::chat::PlayerChatMessage::new(
            link,
            chat_message.signature.map(std::convert::Into::into),
            signed_body,
            Some(decorated_message.clone()),
            crate::net::chat::FilterMask::PassThrough,
        );

        let sender_name = TextComponent::empty();
        if let Some(server) = self.server.upgrade() {
            server.broadcast_chat_message(
                &player_chat_msg,
                Player::is_text_filtering_enabled,
                Some(sender),
                (RAW + 1).into(),
                &sender_name,
                None,
            );
        } else {
            self.broadcast_chat_message(
                &player_chat_msg,
                Player::is_text_filtering_enabled,
                Some(sender),
                (RAW + 1).into(),
                &sender_name,
                None,
            );
        }

        sender
            .chat_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messages_sent += 1;
    }

    pub fn broadcast_packet_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        Self::broadcast_java_players(
            je_packet,
            players
                .iter()
                .filter(|p| !except.contains(&p.gameprofile.id)),
        );
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.iter().filter_map(|p| {
                if except.contains(&p.gameprofile.id) {
                    return None;
                }
                match p.client.as_ref() {
                    ClientPlatform::Bedrock(be_client) => Some(be_client),
                    ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
                }
            }),
        );
    }

    /// Broadcasts the skin layers of a player, encoding the metadata for each Java client's own
    /// protocol version since the tracked data index differs between versions.
    fn broadcast_skin_parts<B: BClientPacket>(
        &self,
        except: &[uuid::Uuid],
        entity_id: i32,
        skin_parts: u8,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in players.iter() {
            if except.contains(&p.gameprofile.id) {
                continue;
            }
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        if !java_recipients.is_empty() {
            let version = CURRENT_MC_VERSION;
            let mut buf = Vec::new();
            for meta in [
                Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
                    skin_parts,
                ),
                Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
                    skin_parts,
                ),
            ] {
                let _ = meta.write(&mut buf, &version);
            }
            buf.put_u8(255);
            let packet = CSetEntityMetadata::new(entity_id.into(), buf.into());
            Self::broadcast_java_clients(&packet, java_recipients.into_iter());
        }

        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Broadcasts a packet to all connected players within the world, excluding the specified players.
    ///
    /// Sends the specified packet to every player currently logged in to the world, excluding the players listed in the `except` parameter.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_except<P: ClientPacket>(&self, except: &[uuid::Uuid], packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(
            packet,
            players
                .iter()
                .filter(|candidate| !except.contains(&candidate.gameprofile.id)),
        );
    }

    pub fn spawn_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        particle: Particle,
    ) {
        for player in self.players.load().iter() {
            player.spawn_particle(position, offset, max_speed, particle_count, particle);
        }
    }

    /// Spawns `minecraft:block` particles textured like the given block state.
    pub fn spawn_block_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        state_id: u16,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state_id)).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Block.to_id() as i32).into(),
            &data,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn spawn_block_crumble(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        particle_count: i32,
        state: BlockStateId,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state.as_u16())).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            0.0,
            particle_count,
            VarInt(Particle::BlockCrumble.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    pub fn spawn_trail_particle(
        &self,
        position: Vector3<f64>,
        target: Vector3<f64>,
        color: i32,
        duration: i32,
        force: bool,
    ) {
        let mut data = Vec::with_capacity(33);
        data.extend_from_slice(&target.x.to_be_bytes());
        data.extend_from_slice(&target.y.to_be_bytes());
        data.extend_from_slice(&target.z.to_be_bytes());
        data.extend_from_slice(&color.to_be_bytes());
        if VarInt(duration).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            force,
            force,
            position,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            1,
            VarInt(Particle::Trail.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    fn broadcast_particle_in_range(&self, packet: &CParticle<'_>) {
        let radius: f64 = if packet.force_spawn { 512.0 } else { 32.0 };
        let players = self.players.load();
        Self::broadcast_java_players(
            packet,
            players.iter().filter(|player| {
                player
                    .get_entity()
                    .block_pos
                    .load()
                    .to_centered_f64()
                    .squared_distance_to_vec(&packet.position)
                    < radius.powi(2)
            }),
        );
    }

    /// Spawns `minecraft:item` particles textured like `stack`.
    pub fn spawn_item_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        stack: &ItemStack,
    ) {
        let mut data = Vec::new();
        if ItemStackSerializer::from(stack.clone())
            .write_template_with_version(&mut data, &CURRENT_MC_VERSION)
            .is_err()
        {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Item.to_id() as i32).into(),
            &data,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn play_sound(&self, sound: Sound, category: SoundCategory, position: &Vector3<f64>) {
        self.play_sound_raw(sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_event_fine(sound, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event_fine(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rng().random::<i64>();
        let packet = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            volume,
            pitch,
            seed,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn play_sound_event_expect(
        &self,
        player: &Player,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        let seed = rng().random::<i64>();
        let packet = CSoundEffect::new(
            data_to_proto_sound(sound),
            category,
            position,
            1.0,
            1.0,
            seed,
        );
        self.broadcast_packet_except(&[player.gameprofile.id], &packet);
    }

    pub fn play_sound_fine(
        &self,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_sound_raw(sound as u16, category, position, volume, pitch);
    }

    /// Plays a custom sound event by identifier for all players in range.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::random::<i64>();
        let packet = CSoundEffect::new(
            pumpkin_protocol::IdOr::Value(pumpkin_protocol::SoundEvent {
                sound_name: sound_name.into(),
                range: None,
            }),
            category,
            position,
            volume,
            pitch,
            seed,
        );
        self.broadcast_packet_all(&packet);
    }

    /// Spawns a cluster of particles in the world for all players in range.
    pub fn spawn_particles(
        &self,
        particle: pumpkin_data::particle::Particle,
        pos: Vector3<f64>,
        count: u32,
        offset: Vector3<f32>,
        max_speed: f32,
    ) {
        let packet = CParticle::new(
            false,
            false,
            pos,
            offset,
            max_speed,
            count as i32,
            (particle.to_id() as i32).into(),
            &[],
        );
        self.broadcast_packet_all(&packet);
    }

    /// Plays a Bedrock level sound for players close enough to hear it.
    pub fn play_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, extra_data, "");
    }

    /// Plays a Bedrock level sound that the client resolves from the actor's sound definitions.
    pub fn play_bedrock_actor_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        actor_identifier: &str,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, -1, actor_identifier);
    }

    fn broadcast_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
        actor_identifier: &str,
    ) {
        let packet = CLevelSoundEvent {
            sound_event: sound_id.to_string(),
            position: Vector3::new(position.x as f32, position.y as f32, position.z as f32),
            data: VarInt(extra_data),
            actor_identifier: actor_identifier.to_string(),
            is_baby: false,
            is_global: false,
            actor_unique_id: 0,
            fire_at_position: None,
        };
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        for player in self.players.load().iter() {
            if is_within_chebyshev_distance(chunk_pos, player.get_entity().chunk_pos.load(), 1)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(data) = client.serialize_packet(&packet)
            {
                client.try_enqueue_packet(data);
            }
        }
    }

    pub fn play_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_raw_expect(player, sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_raw(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::rng().random::<i64>();
        self.play_sound_raw_with_seed(sound_id, category, position, volume, pitch, seed);
    }

    pub fn play_sound_raw_with_seed(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        let packet = CSoundEffect::new(IdOr::Id(sound_id), category, position, volume, pitch, seed);

        // Calculate the number of chunks the sound can be heard from based on its volume.
        let audible_chunks = f64::from(volume.max(1.0)).ceil() as i32;
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            let center = p.get_entity().chunk_pos.load();
            // If the sound reaches their chunk, send it!
            is_within_chebyshev_distance(chunk_pos, center, audible_chunks)
        });

        Self::broadcast_java_players(&packet, recipients);
    }

    pub fn play_sound_raw_expect(
        &self,
        player: &Player,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::rng().random::<i64>();
        let packet = CSoundEffect::new(IdOr::Id(sound_id), category, position, volume, pitch, seed);

        let audible_chunks = f64::from(volume.max(1.0)).ceil() as i32;
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            // Skip the expected player
            if p.gameprofile.id == player.gameprofile.id {
                return false;
            }

            let center = p.get_entity().chunk_pos.load();
            is_within_chebyshev_distance(chunk_pos, center, audible_chunks)
        });

        Self::broadcast_java_players(&packet, recipients);
    }

    pub(crate) fn play_block_toggle_sound(&self, sound: Sound, position: BlockPos) {
        let sample = self
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32();
        self.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            1.0,
            sample * 0.1 + 0.9,
        );
    }

    pub fn play_block_sound(&self, sound: Sound, category: SoundCategory, position: BlockPos) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound(sound, category, &new_vec);
    }

    pub fn play_block_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: BlockPos,
    ) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound_expect(player, sound, category, &new_vec);
    }

    fn tickable_entities<'a>(
        &self,
        entities: &'a [Arc<dyn EntityBase>],
        active_chunks: &FxHashSet<Vector2<i32>>,
    ) -> Vec<&'a Arc<dyn EntityBase>> {
        entities
            .par_iter()
            .filter(|entity| {
                let base = entity.get_entity();
                let chunk = base.chunk_pos.load();
                if active_chunks.contains(&chunk) && self.level.is_chunk_loaded(&chunk) {
                    return true;
                }

                if let Some(mob) = entity.get_mob()
                    && Arc::ptr_eq(&base.world.load().level, &self.level)
                {
                    mob.release_chunk_tickets();
                }
                false
            })
            .collect()
    }

    #[expect(clippy::too_many_lines)]
    pub fn tick(self: &Arc<Self>, server: &Arc<Server>) {
        let start = std::time::Instant::now();

        self.flush_block_updates();
        self.flush_synced_block_events();
        // Scan newly loaded chunks for POIs before the packets, so `/locate poi` finds them.
        self.process_poi_chunks();
        // Vanilla `processPacketsAndTick` handles every player's queued packets before the level
        // tick advances time and runs scheduled ticks, and so before any player ticks.
        let t_packets = std::time::Instant::now();
        self.players.load().par_iter().for_each(|player| {
            player.process_inbound_packets();
        });
        for player in self.players_in_credits.load().iter() {
            player.process_inbound_packets();
        }
        let packet_elapsed = t_packets.elapsed();
        self.update_active_chunks();
        self.tick_environment();
        {
            let _raids_tick = self
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut raids = {
                let mut guard = self
                    .raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                std::mem::take(&mut *guard)
            };
            raids.tick(self);
            {
                let mut guard = self
                    .raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (id, raid) in guard.raid_map.drain() {
                    raids.raid_map.insert(id, raid);
                }
                raids.next_id = raids.next_id.max(guard.next_id);
                *guard = raids;
            }
        }

        // Vanilla `ThreadedLevelLightEngine` drains on the light thread between ticks, so
        // random ticks and precipitation read light from the last tick's changes. One
        // tick-thread slice here; leftover lighting can lag a few ticks behind the blocks.
        self.level.light_engine.drain_queued(&self.level);
        let t_chunks = std::time::Instant::now();
        self.handling_tick.store(true, Ordering::Relaxed);
        self.tick_chunks();
        self.handling_tick.store(false, Ordering::Relaxed);
        let chunk_elapsed = t_chunks.elapsed();

        let players = self.players.load();
        let player_count = players.len();

        let t_players = std::time::Instant::now();
        players.par_iter().for_each(|player| {
            player.tick(server);
        });
        self.encoded_chunk_cache.clear();
        // Vanilla `ServerPlayer.pushEntities`: one player after another, not while frozen
        if server.tick_rate_manager.runs_normally() {
            for player in players.iter() {
                player.push_entities();
            }
        }
        // One player after another, before entities move, like vanilla `doTick` after the
        // level tick
        for player in players.iter() {
            touch_entities(self, player);
        }
        let player_elapsed = t_players.elapsed();

        self.drain_pending_portal_teleports();

        let entities_to_tick = self.entities.load();
        let entity_count = entities_to_tick.len();
        let active_chunks = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let t_entities = std::time::Instant::now();
        let tickable = self.tickable_entities(&entities_to_tick, &active_chunks);

        let despawns_in_peaceful = |entity: &dyn EntityBase| {
            !entity.get_entity().entity_type.allowed_in_peaceful && entity.get_mob().is_some()
        };
        let needs_ordered_entity_ticks = {
            let info = self.level_info.load();
            tickable.iter().any(|entity| {
                let base = entity.get_entity();
                // Rideable minecarts can board entities. Command block minecarts can
                // mount them or change difficulty during their turn.
                base.entity_type == &EntityType::MINECART
                    || (info.game_rules.command_blocks_work
                        && base.entity_type == &EntityType::COMMAND_BLOCK_MINECART)
                    || (info.difficulty == Difficulty::Peaceful
                        && despawns_in_peaceful(entity.as_ref()))
                    || base.has_vehicle()
            })
        };
        // Discarding a mob can dismount riders and release a leash at a saved position.
        // Entities that can affect each other tick in list order; separate islands run in
        // parallel.
        let islands = if needs_ordered_entity_ticks {
            None
        } else {
            self.plan_entity_islands(
                &server.plugin_manager,
                &server.advanced_config.world.entity_islands,
                &entities_to_tick,
                &tickable,
                &players,
            )
        };
        let first_order = self.level.reserve_entity_tick_orders(tickable.len());
        let set_turn_order = |index: usize| {
            order::set_entity_order(Some(first_order + index as u64 * order::ORDERS_PER_ENTITY));
        };

        let discard_peaceful_mob = |index: usize| {
            // Use the mob's original turn order for spawns and scheduled block or fluid ticks.
            let entity = tickable[index];
            set_turn_order(index);
            if self.discard_entity(entity.as_ref()) {
                let base = entity.get_entity();
                // Java advances the tick count and handles the leash after discarding the mob.
                base.tick_count.fetch_add(1, Relaxed);
                base.tick_leash(entity.as_ref());
                // Release the holder even when a plugin vetoes the lead drop.
                base.remove_leash();
            }
        };
        let should_discard = |index: usize| {
            despawns_in_peaceful(tickable[index].as_ref())
                && self.level_info.load().difficulty == Difficulty::Peaceful
        };
        if let Some(islands) = islands {
            // A late switch to Peaceful can require removals with unbounded effects.
            // Skip the mob's turn. Other entities can still find, damage, or kill it
            // before the serial discard runs.
            let mut deferred: Vec<_> = islands
                .islands
                .par_iter()
                .with_max_len(1)
                .flat_map_iter(|island| {
                    let mut deferred = Vec::new();
                    for &index in island {
                        if tickable[index].get_entity().is_removed() {
                            continue;
                        }
                        if should_discard(index) {
                            deferred.push(index);
                        } else {
                            #[cfg(debug_assertions)]
                            entity_islands::enter(&islands, tickable[index].get_entity().entity_id);
                            set_turn_order(index);
                            tick_entity(tickable[index].as_ref(), server);
                        }
                    }
                    order::set_entity_order(None);
                    #[cfg(debug_assertions)]
                    entity_islands::leave();
                    deferred
                })
                .collect();
            deferred.sort_unstable();
            for index in deferred {
                discard_peaceful_mob(index);
            }
            order::set_entity_order(None);
            // Position riders outside the parallel workers, including links established
            // externally after the tick was planned.
            tickable.par_iter().for_each(|entity| {
                if !entity.is_passenger() && entity.get_entity().has_passengers() {
                    crate::entity::ride_tick_riders(entity.as_ref());
                }
            });
        } else {
            let ticking = std::cell::OnceCell::new();
            for (index, entity) in tickable.iter().enumerate() {
                let base = entity.get_entity();
                if base.is_removed() {
                    continue;
                }
                if should_discard(index) {
                    discard_peaceful_mob(index);
                    continue;
                }
                // Vanilla still checks despawn at the rider's own slot. Its gameplay
                // tick happens when its vehicle reaches the passenger tree.
                if base.get_vehicle().is_some_and(|vehicle| {
                    // A plugin can mount an entity on a player. A root player runs in
                    // the player phase, so its passenger still needs a list turn.
                    let vehicle_can_tick_passengers =
                        vehicle.get_player().is_none() || vehicle.is_passenger();
                    let vehicle = vehicle.get_entity();
                    vehicle_can_tick_passengers
                        && !vehicle.is_removed()
                        && vehicle.has_passenger(base.entity_id)
                }) {
                    continue;
                }
                set_turn_order(index);
                tick_entity(entity.as_ref(), server);
                if !base.is_removed() && base.has_passengers() {
                    let ticking = ticking.get_or_init(|| {
                        tickable
                            .iter()
                            .map(|entity| entity.get_entity().entity_id)
                            .collect()
                    });
                    tick_passengers(entity.as_ref(), ticking, server);
                }
            }
            order::set_entity_order(None);
        }
        self.order_tick_spawns();
        let entity_elapsed = t_entities.elapsed();

        // Like vanilla `sendChanges`: before the next tick's packets
        for player in players.iter() {
            player.send_velocity_changes();
        }
        self.entity_tracker.update_all(self);

        let mut block_entities: Vec<Arc<dyn BlockEntity>> = Vec::new();
        if self.block_entities.len() < active_chunks.len() {
            for chunk_block_entities in &self.block_entities {
                if active_chunks.contains(chunk_block_entities.key()) {
                    block_entities.extend(chunk_block_entities.values().cloned());
                }
            }
        } else {
            for chunk_pos in active_chunks.iter() {
                if let Some(chunk_block_entities) = self.block_entities.get(chunk_pos) {
                    block_entities.extend(chunk_block_entities.values().cloned());
                }
            }
        }
        let block_entity_count = block_entities.len();

        let t_be = std::time::Instant::now();
        if self.moving_blocks.is_empty() {
            block_entities.par_chunks(16).for_each(|batch| {
                for be in batch {
                    if be.game_event_listener().is_none() {
                        be.tick(self);
                    }
                }
            });
        } else {
            let (moving_blocks, other_block_entities): (Vec<_>, Vec<_>) = block_entities
                .iter()
                .partition(|be| MovingBlocks::is_moving_block(be.as_ref()));
            other_block_entities.par_chunks(16).for_each(|batch| {
                for be in batch {
                    if be.game_event_listener().is_none() {
                        be.tick(self);
                    }
                }
            });
            // Moving blocks push entities, so they tick one at a time like vanilla.
            self.moving_blocks.tick(self, moving_blocks);
        }
        for be in &block_entities {
            if be.game_event_listener().is_some() {
                be.tick(self);
            }
        }
        // Drained after all ticks, so changes (hopper -> chest) land in the same tick.
        self.flush_comparator_updates(&block_entities);
        self.flush_dirty_block_entities(&block_entities);
        if self.level.chunk_save_hook.load().is_none() {
            self.attach_level_hooks();
        }
        let block_entity_elapsed = t_be.elapsed();

        self.level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send_change();

        if let Some(ref fight_mutex) = self.dragon_fight {
            dragon_fight::DragonFight::tick(fight_mutex, self);
        }

        let total_elapsed = start.elapsed();
        if total_elapsed.as_millis() > 50 {
            debug!(
                "Slow Tick [{}ms]: Packets: {:?} | Chunks: {:?} | Players({}): {:?} | Entities({}): {:?} | Block Entities({}): {:?}",
                total_elapsed.as_millis(),
                packet_elapsed,
                chunk_elapsed,
                player_count,
                player_elapsed,
                entity_count,
                entity_elapsed,
                block_entity_count,
                block_entity_elapsed,
            );
        }
    }

    fn plan_entity_islands(
        &self,
        plugins: &crate::plugin::PluginManager,
        islands_config: &pumpkin_config::world::EntityIslandsConfig,
        entities_to_tick: &[Arc<dyn EntityBase>],
        tickable: &[&Arc<dyn EntityBase>],
        players: &[Arc<Player>],
    ) -> Option<entity_islands::Islands> {
        let plan_islands = !entity_islands::plugins_observe_entity_ticks(plugins)
            && !tickable.iter().any(|entity| {
                entity
                    .get_mob()
                    .is_some_and(|mob| mob.requires_serial_tick(plugins))
            })
            && self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_plan(tickable.len());
        if plan_islands {
            let islands = (|| {
                let mut passive_writes = Vec::new();
                let observes_block_writes =
                    entity_islands::plugins_observe_passive_block_writes(plugins);
                for entity in entities_to_tick {
                    if let Some(mob) = entity.get_mob()
                        && let Some(reach) = mob.passive_block_writes()
                    {
                        if observes_block_writes || mob.requires_serial_tick(plugins) {
                            return None;
                        }
                        passive_writes.push((entity.get_entity().entity_id, reach));
                    }
                }
                let reports: Vec<_> = tickable
                    .par_iter()
                    .map(|entity| entity_islands::EntityReach::of(entity.as_ref(), islands_config))
                    .collect();
                let block_write_checks: Vec<_> = reports
                    .iter()
                    .zip(tickable)
                    .map(|(report, entity)| report.block_write_check(entity.as_ref()))
                    .collect();
                let mut reaches = entity_islands::resolve(reports, islands_config)?;
                entity_islands::prune_block_writes(
                    self,
                    &mut reaches,
                    &block_write_checks,
                    &passive_writes,
                )?;
                let nodes: Vec<_> = tickable
                    .iter()
                    .map(|entity| entity.get_entity().entity_id)
                    .zip(reaches)
                    .collect();
                let ticking: FxHashSet<i32> = nodes.iter().map(|(id, _)| *id).collect();
                let idle_entities: Vec<_> = entities_to_tick
                    .iter()
                    .map(|entity| entity.get_entity())
                    .filter(|entity| !ticking.contains(&entity.entity_id))
                    .map(|entity| (entity.entity_id, entity.bounding_box.load()))
                    .collect();
                // Includes the vehicle, like the pickup area.
                let player_bodies: Vec<_> = players
                    .iter()
                    .map(|player| (player.get_entity().entity_id, pickup_body(player).0))
                    .collect();
                let mut islands = entity_islands::partition_with_passive_writes(
                    &nodes,
                    &idle_entities,
                    &player_bodies,
                    &passive_writes,
                )?;
                // Start the largest islands first.
                islands
                    .islands
                    .sort_by_key(|island| std::cmp::Reverse(island.len()));
                Some(islands)
            })();
            let parallel = self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_plan(islands.as_ref().map_or(tickable.len(), |islands| {
                    islands.islands.first().map_or(0, Vec::len)
                }));
            islands.filter(|_| parallel)
        } else {
            None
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

    // A listener can silently replace a block or revert an intermediate update.
    // Read under the queue lock so we cannot overwrite a newer notification.
    // Release chunk and section guards before locking this queue.
    fn queue_current_block(&self, position: &BlockPos) {
        let mut changes = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = self.get_block_state_id_if_loaded(position) {
            changes.insert(*position, current);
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
        for (pos, _) in changes {
            if let Some(current) = self.get_block_state_id_if_loaded(pos) {
                guard.insert(*pos, current);
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    pub fn flush_block_updates(&self) {
        let mut block_state_updates_by_chunk_section: HashMap<
            Vector3<i32>,
            Vec<(BlockPos, BlockStateId)>,
        > = HashMap::new();
        let changes = {
            let mut guard = self
                .unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        for (position, block_state_id) in changes {
            let chunk_section = chunk_section_from_pos(&position);
            block_state_updates_by_chunk_section
                .entry(chunk_section)
                .or_default()
                .push((position, block_state_id));
        }

        // TODO: only send packet to players who have the chunks loaded
        // TODO: Send light updates to update the wire directly next to a broken block
        for (chunk_section, updates) in block_state_updates_by_chunk_section {
            if updates.is_empty() {
                continue;
            }
            let chunk_pos = Vector2::new(chunk_section.x, chunk_section.z);
            if updates.len() == 1 {
                let (block_pos, block_state_id) = updates[0];
                let be_block_id = BlockState::to_be_network_id(block_state_id);
                self.broadcast_to_chunk_editioned(
                    chunk_pos,
                    &CBlockUpdate::new(block_pos, i32::from(block_state_id.as_u16()).into()),
                    &pumpkin_protocol::bedrock::client::CUpdateBlock::new(block_pos, be_block_id),
                );
                if let Some(block_entity) = self.get_existing_block_entity(&block_pos)
                    && let Some(nbt) = block_entity.chunk_data_nbt()
                {
                    let bytes = pumpkin_nbt::Nbt::from(nbt).write_unnamed();
                    self.broadcast_to_chunk(
                        chunk_pos,
                        &CBlockEntityData::new(
                            block_pos,
                            VarInt(block_entity.get_id() as i32),
                            bytes.as_ref().into(),
                        ),
                    );
                }
                if let Some(data) = self.bedrock_block_entity_data(block_state_id, block_pos) {
                    self.broadcast_to_chunk_bedrock(
                        chunk_pos,
                        &CBlockActorData::new(block_pos, data),
                    );
                }
            } else {
                let players = self.players.load();
                let mut java_recipients = Vec::new();

                let recipients = players.iter().filter(|p| {
                    p.watched_section
                        .load()
                        .is_within_distance(chunk_pos.x, chunk_pos.y)
                });

                let mut bedrock_packets = Vec::new();
                for (block_pos, block_state_id) in &updates {
                    let be_block_id = BlockState::to_be_network_id(*block_state_id);
                    let update_packet = pumpkin_protocol::bedrock::client::CUpdateBlock::new(
                        *block_pos,
                        be_block_id,
                    );
                    let actor_packet = self
                        .bedrock_block_entity_data(*block_state_id, *block_pos)
                        .map(|data| CBlockActorData::new(*block_pos, data));
                    bedrock_packets.push((update_packet, actor_packet));
                }

                let mut bedrock_recipients = Vec::new();
                for p in recipients {
                    match p.client.as_ref() {
                        ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                        ClientPlatform::Bedrock(be_client) => {
                            bedrock_recipients.push(be_client);
                        }
                        ClientPlatform::SimulatedPlayer(_) => {}
                    }
                }

                for be_client in bedrock_recipients {
                    for (update_packet, actor_packet) in &bedrock_packets {
                        if let Ok(data) = be_client.serialize_packet(update_packet) {
                            be_client.try_enqueue_packet(data);
                        }
                        if let Some(actor_packet) = actor_packet
                            && let Ok(data) = be_client.serialize_packet(actor_packet)
                        {
                            be_client.try_enqueue_packet(data);
                        }
                    }
                }

                Self::broadcast_java_clients(
                    &CMultiBlockUpdate::new(&updates),
                    java_recipients.into_iter(),
                );

                for (block_pos, _) in &updates {
                    if let Some(block_entity) = self.get_existing_block_entity(block_pos)
                        && let Some(nbt) = block_entity.chunk_data_nbt()
                    {
                        let bytes = pumpkin_nbt::Nbt::from(nbt).write_unnamed();
                        self.broadcast_to_chunk(
                            chunk_pos,
                            &CBlockEntityData::new(
                                *block_pos,
                                VarInt(block_entity.get_id() as i32),
                                bytes.as_ref().into(),
                            ),
                        );
                    }
                }
            }

            let mut bedrock_water_packets = Vec::new();
            for (block_pos, block_state_id) in &updates {
                let water_state = bedrock_water_state(*block_state_id);
                let packet = pumpkin_protocol::bedrock::client::CUpdateBlock::with_layer(
                    *block_pos,
                    BlockState::to_be_network_id(water_state),
                    1,
                );
                bedrock_water_packets.push(packet);
            }

            if !bedrock_water_packets.is_empty() {
                let players = self.players.load();
                let recipients = players.iter().filter(|player| {
                    player
                        .watched_section
                        .load()
                        .is_within_distance(chunk_pos.x, chunk_pos.y)
                });
                for player in recipients {
                    if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                        for packet in &bedrock_water_packets {
                            if let Ok(data) = client.serialize_packet(packet) {
                                client.try_enqueue_packet(data);
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn tick_environment(self: &Arc<Self>) {
        let time_of_day = {
            let mut level_time = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let advance_time = self.level_info.load().game_rules.advance_time;
            // Vanilla `ServerLevel.tickTime`. Periodic `CUpdateTime` is
            // `forceGameTimeSynchronization` in `Server::tick_worlds`, *before*
            // this increment.
            level_time.tick(advance_time);

            // Auto-save logic
            if level_time.world_age % 100 == 0 {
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
                    if autosave == 0 || level_time.world_age % autosave != 0 {
                        self.level.level_channel.notify();
                    }
                }
            }
            if self.level.autosave_ticks > 0 && self.level.save_enabled.load(Relaxed) {
                let autosave = self.level.autosave_ticks as i64;
                if autosave > 0 && level_time.world_age % autosave == 0 {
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
            level_time.time_of_day
        };

        let should_reset_weather = {
            let mut weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            weather.tick_weather(self);
            self.can_have_weather()
                && weather.should_advance_cycle(self)
                && (weather.raining || weather.thundering)
        };

        if self.should_skip_night() {
            let level_time = {
                let mut guard = self
                    .level_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let time = time_of_day + 24000;
                guard.set_time(time - time % 24000);
                guard.clone()
            };
            level_time.send_time(self);

            self.wake_up_all_players();

            if should_reset_weather {
                let mut weather = self
                    .weather
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                weather.reset_weather_cycle(self);
            }
        }
    }

    #[expect(clippy::too_many_lines)]
    pub fn tick_chunks(self: &Arc<Self>) {
        const BATCH_SIZE: usize = 32;
        const INHABITED_TIME_BATCH_SIZE: usize = 1024;
        let random_tick_speed = self.level_info.load().game_rules.random_tick_speed;

        let active_chunks = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tick_data = self.level.get_tick_data(&active_chunks, random_tick_speed);

        // 1. Ordered Block Ticks (vanilla `LevelTicks.runCollectedTicks` runs in
        // `(TickPriority, sub_tick_order)` order; running chunks in parallel breaks priority
        // ordering and `will_block_tick_this_tick` whenever more than 32 ticks are due).
        self.pending_block_ticks_this_tick.clear();
        for scheduled_tick in &tick_data.block_ticks {
            self.pending_block_ticks_this_tick
                .insert((scheduled_tick.position, scheduled_tick.value.id));
        }
        for scheduled_tick in &tick_data.block_ticks {
            let pos = scheduled_tick.position;
            let scheduled_block = scheduled_tick.value;
            self.pending_block_ticks_this_tick
                .remove(&(pos, scheduled_block.id));
            let block = self.get_block(&pos);
            if block.id != scheduled_block.id {
                continue;
            }
            if let Some(pumpkin_block) = self.block_registry.get_pumpkin_block(block.id) {
                pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                    world: self,
                    block,
                    position: &pos,
                });
            }
        }
        self.pending_block_ticks_this_tick.clear();

        // 2. Parallel Fluid Ticks via Rayon
        let world = self.clone();
        tick_data
            .fluid_ticks
            .par_chunks(BATCH_SIZE)
            .for_each(|batch| {
                let world = world.clone();
                for scheduled_tick in batch {
                    let pos = scheduled_tick.position;
                    let fluid = world.get_fluid(&pos);
                    if let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id) {
                        pumpkin_fluid.on_scheduled_tick(&world, fluid, &pos);
                    }
                }
            });

        // 3. Parallel Random Ticks via Rayon
        let world = self.clone();
        tick_data
            .random_ticks
            .par_chunks(BATCH_SIZE)
            .for_each(|batch| {
                let world = world.clone();
                for scheduled_tick in batch {
                    let pos = scheduled_tick.position;
                    let (block, fluid) =
                        match (scheduled_tick.tick_block, scheduled_tick.tick_fluid) {
                            (true, true) => {
                                let (b, f) = world.get_block_and_fluid(&pos);
                                (Some(b), Some(f))
                            }
                            (true, false) => (Some(world.get_block(&pos)), None),
                            (false, true) => (None, Some(world.get_fluid(&pos))),
                            (false, false) => (None, None),
                        };

                    if let Some(block) = block
                        && let Some(pumpkin_block) =
                            world.block_registry.get_pumpkin_block(block.id)
                    {
                        pumpkin_block.random_tick(RandomTickArgs {
                            world: &world,
                            block,
                            position: &pos,
                        });
                    }

                    if let Some(fluid) = fluid
                        && let Some(pumpkin_fluid) =
                            world.block_registry.get_pumpkin_fluid(fluid.id)
                    {
                        pumpkin_fluid.random_tick(fluid, &world, &pos);
                    }
                }
            });

        // 4. Calculate Spawn List (Sequential setup)
        let spawn_state = self.spawn_state.load();
        let (spawn_mobs, spawn_monsters, peaceful) = {
            let lock = self.level_info.load();
            (
                lock.game_rules.spawn_mobs,
                lock.game_rules.spawn_monsters,
                lock.difficulty == Difficulty::Peaceful,
            )
        };
        let spawn_enemies = !peaceful && spawn_monsters && spawn_mobs;
        let spawn_list = spawn_list_for_tick(self, &spawn_state, spawn_mobs, spawn_enemies);

        // 5. Chunk Weather (thunder, ice, snow, cauldron precipitation)
        for &chunk_pos in active_chunks.iter() {
            self.tick_chunk_weather(chunk_pos, random_tick_speed);
        }

        // 6. Sequential Chunk Spawners (vanilla `tickSpawningChunks`)
        if !spawn_list.is_empty() {
            let mut spawning_chunks = Vec::new();
            for pos in active_chunks.iter() {
                if let Some(chunk) = self.level.read_chunk_sync(pos, std::clone::Clone::clone) {
                    spawning_chunks.push((*pos, chunk));
                }
            }

            spawning_chunks.shuffle(&mut rng());

            for (pos, chunk) in spawning_chunks {
                self.tick_spawning_chunk(pos, &chunk, &spawn_list, &spawn_state);
            }
        }

        if spawn_mobs && self.dimension == Dimension::OVERWORLD {
            self.phantom_spawner.tick(self, spawn_enemies);
            self.patrol_spawner.tick(self, spawn_enemies);
            self.cat_spawner.tick(self);
            self.village_siege.tick(self, spawn_enemies);
            self.wandering_trader_spawner.tick(self);
        }

        // Batch these cheap lookups and atomic increments to avoid waking Rayon
        // workers for tiny tasks every tick, while retaining parallelism for large sets.
        let loaded_chunks = self.level.loaded_chunks.clone();
        let active_chunks_vec: Vec<_> = active_chunks.iter().copied().collect();
        active_chunks_vec
            .par_iter()
            .with_min_len(INHABITED_TIME_BATCH_SIZE)
            .for_each(|pos| {
                if let Some(chunk) = loaded_chunks.get(pos) {
                    chunk.inhabited_time.fetch_add(1, Relaxed);
                }
            });
    }

    pub fn contains_any_liquid(&self, bounding_box: BoundingBox) -> bool {
        let min_x = bounding_box.min.x.floor() as i32;
        let max_x = bounding_box.max.x.ceil() as i32;
        let min_y = bounding_box.min.y.floor() as i32;
        let max_y = bounding_box.max.y.ceil() as i32;
        let min_z = bounding_box.min.z.floor() as i32;
        let max_z = bounding_box.max.z.ceil() as i32;

        for x in min_x..max_x {
            for y in min_y..max_y {
                for z in min_z..max_z {
                    let pos = BlockPos::new(x, y, z);
                    if self.get_fluid_and_fluid_state(&pos).0.id != Fluid::EMPTY.id {
                        return true;
                    }
                }
            }
        }

        false
    }

    // FlowingFluid.getFlow()
    pub fn get_fluid_velocity(
        &self,
        pos0: BlockPos,
        fluid0: &Fluid,
        state0: &FluidState,
    ) -> Vector3<f64> {
        let mut velo = Vector3::default();

        for dir in BlockDirection::horizontal() {
            let offset = dir.to_offset();
            let pos = pos0.offset(offset);

            let (neighbor_fluid, neighbor_state) = self.get_fluid_and_fluid_state(&pos);

            if neighbor_fluid.matches_type(fluid0) {
                let mut neighbor_height = neighbor_state.height;
                let mut amplitude = 0.0;

                if neighbor_height == 0.0 {
                    let state_id = self.get_block_state_id(&pos);
                    let block_id = state_id.to_block_id();
                    let block_state = state_id.to_state();

                    let blocks_movement = blocks_movement(block_state, block_id);

                    if !blocks_movement {
                        let down_pos = pos.down();
                        let (down_fluid, down_state) = self.get_fluid_and_fluid_state(&down_pos);

                        if down_fluid.matches_type(fluid0) {
                            neighbor_height = down_state.height;
                            if neighbor_height > 0.0 {
                                amplitude = f64::from(state0.height)
                                    - (f64::from(neighbor_height) - 0.888_888_9);
                            }
                        }
                    }
                } else if neighbor_height > 0.0 {
                    amplitude = f64::from(state0.height) - f64::from(neighbor_height);
                }

                if amplitude != 0.0 {
                    velo.x += f64::from(offset.x) * amplitude;
                    velo.z += f64::from(offset.z) * amplitude;
                }
            }
        }

        if state0.falling {
            for dir in BlockDirection::horizontal() {
                let pos = pos0.offset(dir.to_offset());

                if self.is_solid_face(fluid0.id, pos, dir.to_block_direction())
                    || self.is_solid_face(fluid0.id, pos.up(), dir.to_block_direction())
                {
                    if velo.length_squared() != 0.0 {
                        velo = velo.normalize();
                    }

                    velo.y -= 6.0;
                    break;
                }
            }
        }

        if velo.length_squared() == 0.0 {
            velo
        } else {
            velo.normalize()
        }
    }

    // FlowingFluid.isSolidFace()
    fn is_solid_face(&self, fluid0_id: u16, pos: BlockPos, direction: BlockDirection) -> bool {
        let id = self.get_block_state_id(&pos);

        let fluid = Fluid::from_state_id(id).unwrap_or(&Fluid::EMPTY);

        if Fluid::same_fluid_type(fluid.id, fluid0_id) {
            return false;
        }

        if direction == BlockDirection::Up {
            return true;
        }

        let block = Block::from_state_id(id);
        let state = BlockState::from_id(id);

        // Doesn't count blue ice or packed ice

        if block == &Block::ICE || block == &Block::FROSTED_ICE {
            return false;
        }

        state.is_side_solid(direction)
    }

    pub fn check_outline<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        use_outline_shape: bool,
        mut using_outline_shape: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        if state.outline_shapes.is_empty() {
            // Apparently we need this for air and moving pistons

            return true;
        }

        let mut inside = false;
        'shapes: for shape in state.get_block_outline_shapes_at(&pos) {
            let outline_shape = shape.at_pos(pos);

            if outline_shape.intersects(bounding_box) {
                inside = true;

                if !use_outline_shape {
                    break 'shapes;
                }

                using_outline_shape(&outline_shape);
            }
        }

        inside
    }

    pub fn check_collision<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        use_collision_shape: bool,
        mut on_collision: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        if state.is_air() || !state.is_solid() {
            return false;
        }

        let mut shapes = state
            .get_block_collision_shapes_at(&pos)
            .map(|shape| shape.at_pos(pos));

        if use_collision_shape {
            let mut collided = false;
            for collision_shape in shapes {
                if collision_shape.intersects(bounding_box) {
                    collided = true;
                    // Convert to BB and trigger the callback
                    on_collision(&collision_shape);
                }
            }
            collided
        } else {
            shapes.any(|s| s.intersects(bounding_box))
        }
    }

    // For adjusting movement
    pub fn get_block_collisions(
        &self,
        bounding_box: BoundingBox,
        entity: &dyn EntityBase,
    ) -> (Vec<BoundingBox>, Vec<(usize, BlockPos)>) {
        let mut collisions = Vec::new();

        let mut positions = Vec::new();

        let min = BlockPos::floored_v(bounding_box.min.add_raw(0.0, -0.50001, 0.0));
        let max = bounding_box.max_block_pos();
        let pos_iter = BlockPos::iterate(min, max);
        let ignored = entity.ignored_block_collisions();

        for pos in pos_iter {
            if ignored.is_some_and(|(below, slope)| pos == below || slope == Some(pos)) {
                continue;
            }
            let state = self.get_block_state(&pos);

            if state.is_air() {
                continue;
            }

            let block = Block::from_state_id(state.id);
            let mut collided = false;

            if block == &Block::MOVING_PISTON {
                // Added from the moving block below, its shape can leave the cell.
                continue;
            }
            if block == &Block::POWDER_SNOW {
                if let Some(shape) =
                    crate::block::blocks::powder_snow::collision_shape_for_entity(entity, &pos)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else if block == &Block::LAVA || block == &Block::WATER {
                if let Some(shape) =
                    Self::liquid_collision_shape_for_entity(entity, self, &pos, state.id)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else {
                for shape in state.get_block_collision_shapes_at(&pos) {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            }

            if collided {
                positions.push((collisions.len(), pos));
            }
        }

        // TODO: a saved moving block is indexed only once its chunk turns active and restores
        // it, so a loaded but inactive chunk gives no moving block collisions until then.
        for pos in self.moving_blocks.near(&bounding_box) {
            let mut collided = false;
            for shape in self.moving_piston_collision_shapes(&pos) {
                let shape = shape.at_pos(pos);
                if shape.intersects(&bounding_box) {
                    collided = true;
                    collisions.push(shape);
                }
            }
            if collided {
                positions.push((collisions.len(), pos));
            }
        }

        (collisions, positions)
    }

    fn liquid_collision_shape_for_entity(
        entity: &dyn EntityBase,
        world: &Self,
        position: &BlockPos,
        state_id: BlockStateId,
    ) -> Option<BoundingBox> {
        if pumpkin_data::block_properties::WaterLikeProperties::from_state_id(state_id).level != 0 {
            return None;
        }
        let mob = entity.get_mob()?;
        let shape = mob.liquid_collision_shape()?;
        let fluid = pumpkin_data::fluid::Fluid::from_state_id(state_id)?;
        (entity.get_entity().is_above_shape(&shape, position)
            && mob.can_stand_on_fluid(fluid)
            && !world.get_fluid(&position.up()).matches_type(fluid))
        .then_some(shape)
    }

    /// Vanilla `findFreePosition`: the point in `allowed_centers` closest to `preferred_center`
    /// where a box of `size` touches no block inside the world border.
    pub fn find_free_position(
        &self,
        source: &dyn EntityBase,
        allowed_centers: &BoundingBox,
        preferred_center: Vector3<f64>,
        size: Vector3<f64>,
    ) -> Option<Vector3<f64>> {
        let (collisions, _) =
            self.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), source);
        let mut free_spots = vec![*allowed_centers];
        {
            let border = self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for shape in collisions {
                if !border.contains(shape.min.x, shape.min.z)
                    || !border.contains(shape.max.x - 1.0E-5, shape.max.z - 1.0E-5)
                {
                    continue;
                }
                let blocked = shape.expand(size.x / 2.0, size.y / 2.0, size.z / 2.0);
                free_spots = free_spots
                    .iter()
                    .flat_map(|spot| spot.subtract(&blocked))
                    .collect();
            }
        }
        free_spots
            .iter()
            .map(|spot| spot.closest_point_to(preferred_center))
            .min_by(|a, b| {
                (*a - preferred_center)
                    .length_squared()
                    .total_cmp(&(*b - preferred_center).length_squared())
            })
    }

    pub fn is_space_empty(&self, bounding_box: BoundingBox) -> bool {
        let min = bounding_box.min_block_pos();
        let max = bounding_box.max_block_pos();

        for pos in BlockPos::iterate(min, max) {
            let state = self.get_block_state(&pos);
            let collided = Self::check_collision(&bounding_box, pos, state, false, |_| ());

            if collided {
                return false;
            }
        }
        true
    }

    /// Vanilla `CollisionGetter.noBlockCollision` for `bounding_box`.
    pub fn no_block_collision(&self, bounding_box: BoundingBox) -> bool {
        // Vanilla scans one block past the box so shapes that overhang their block are found.
        let min = bounding_box
            .min_block_pos()
            .offset(Vector3::new(-1, -1, -1));
        let max = bounding_box.max_block_pos().offset(Vector3::new(1, 1, 1));
        BlockPos::iterate(min, max).all(|position| {
            self.get_block_state(&position)
                .get_block_collision_shapes_at(&position)
                .all(|shape| !shape.at_pos(position).intersects(&bounding_box))
        })
    }

    /// No other entity that blocks building overlaps `entity`, ignoring its own vehicle group.
    pub fn is_unobstructed(&self, entity: &Entity) -> bool {
        let bounds = entity.bounding_box.load();
        let root_vehicle = entity.root_vehicle_id();
        let unobstructed = |other: &dyn EntityBase| {
            let other = other.get_entity();
            !other.is_alive() || !other.blocks_building || other.root_vehicle_id() == root_vehicle
        };
        self.get_entities_at_box(&bounds)
            .iter()
            .all(|other| unobstructed(other.as_ref()))
            && self
                .get_players_at_box(&bounds)
                .iter()
                .all(|player| player.is_spectator() || unobstructed(player.as_ref()))
    }

    /// A living, non-spectator player is within `range` of `pos`; a negative range matches any.
    pub fn has_nearby_alive_player(&self, pos: Vector3<f64>, range: f64) -> bool {
        self.players.load().iter().any(|player| {
            !player.is_spectator()
                && player.get_entity().is_alive()
                && (range < 0.0
                    || player.get_entity().pos.load().squared_distance_to_vec(&pos) < range * range)
        })
    }

    pub(crate) fn loaded_and_entity_can_stand_on_face(
        &self,
        pos: &BlockPos,
        entity: &dyn EntityBase,
        face: BlockDirection,
    ) -> bool {
        let Some(state) = self.get_block_state_if_loaded(pos) else {
            return false;
        };
        if state.id.to_block() == &Block::POWDER_SNOW {
            crate::block::blocks::powder_snow::collision_shape_for_entity(entity, pos).is_some_and(
                |shape| BlockState::collision_shape_is_face_full(std::iter::once(shape), face),
            )
        } else {
            state.is_collision_face_full(face)
        }
    }

    pub fn no_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        self.is_space_empty(bounding_box)
            && self.no_entity_collision(Some(source), bounding_box)
            && self.no_border_collision(source, bounding_box)
    }

    pub fn no_entity_collision(
        &self,
        source: Option<&dyn EntityBase>,
        bounding_box: BoundingBox,
    ) -> bool {
        let average_size = ((bounding_box.max.x - bounding_box.min.x)
            + (bounding_box.max.y - bounding_box.min.y)
            + (bounding_box.max.z - bounding_box.min.z))
            / 3.0;
        if average_size < 1.0E-7 {
            return true;
        }

        let area = bounding_box.expand_all(1.0E-7);
        !self.get_all_at_box(&area).iter().any(|entity| {
            let other = entity.get_entity();
            !entity.is_spectator()
                && source.is_none_or(|source| other.entity_id != source.get_entity().entity_id)
                && entity.is_collidable(source)
                && source
                    .is_none_or(|source| !source.get_entity().is_passenger_of_same_vehicle(other))
        })
    }

    pub fn no_border_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        let border = self
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !border.is_inside_close_to_border(source.get_entity(), &bounding_box)
            || border.collision_shape_contains(&bounding_box)
    }

    /// Vanilla's `BlockView.getDismountHeight()`.
    /// Returns the Y surface height for dismounting at the given block position,
    /// or `f64::NEG_INFINITY` if no valid surface exists.
    pub fn get_dismount_height(&self, pos: &BlockPos) -> f64 {
        let state = self.get_block_state(pos);
        let max_y = state
            .get_block_collision_shapes_at(pos)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if max_y != f64::NEG_INFINITY {
            return max_y;
        }
        // No collision at pos — check block below
        let below = BlockPos(Vector3::new(pos.0.x, pos.0.y - 1, pos.0.z));
        let below_state = self.get_block_state(&below);
        let below_max_y = below_state
            .get_block_collision_shapes_at(&below)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if below_max_y >= 1.0 {
            below_max_y - 1.0
        } else {
            f64::NEG_INFINITY
        }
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

    fn tick_chunk_weather(self: &Arc<Self>, chunk_pos: Vector2<i32>, random_tick_speed: i64) {
        if !self.level.is_chunk_loaded(&chunk_pos) {
            return;
        }
        let mut rand_gen = rng();
        if self.is_raining() && self.is_thundering() && rand_gen.random_range(0..100_000) == 0 {
            self.tick_thunder(chunk_pos);
        }
        let samples = random_tick_speed.max(0);
        let min_x = chunk_pos.x << 4;
        let min_z = chunk_pos.y << 4;
        for _ in 0..samples {
            if rand_gen.random_range(0..48) == 0 {
                let rand_val = rand_gen.random::<i32>() >> 2;
                let random_pos =
                    BlockPos::new(min_x + (rand_val & 15), 0, min_z + ((rand_val >> 8) & 15));
                self.tick_precipitation(random_pos);
            }
        }
    }

    pub fn tick_precipitation(self: &Arc<Self>, pos: BlockPos) {
        let top_pos = BlockPos::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        );
        let below_pos = top_pos.down();
        let biome = self.get_biome(&top_pos);

        if self.should_freeze_at(biome, &below_pos) {
            crate::block::fluid::form_from_fluid(self, &below_pos, &Block::WATER, &Block::ICE);
        }

        if !self.is_raining() {
            return;
        }

        let max_snow_height = self
            .level_info
            .load()
            .game_rules
            .max_snow_accumulation_height;
        if max_snow_height > 0 && self.should_snow_at(biome, &top_pos) {
            let (top_block, top_state_id) = self.get_block_and_state_id(&top_pos);
            let next_snow_state = if top_block == &Block::SNOW {
                let mut props =
                    pumpkin_data::block_properties::SnowLikeProperties::from_state_id(top_state_id);
                let cap = max_snow_height.min(8) as u8;
                (props.layers < cap).then(|| {
                    props.layers += 1;
                    props.to_state_id(&Block::SNOW)
                })
            } else {
                Some(Block::SNOW.default_state.id)
            };
            if let Some(new_state_id) = next_snow_state {
                let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
                    self.clone(),
                    top_pos,
                    &Block::SNOW,
                );
                if self.fire_block_event(&top_pos, top_block, event).is_some() {
                    self.set_block_state_if(&top_pos, new_state_id, BlockFlags::NOTIFY_ALL, |id| {
                        id == top_state_id
                    });
                }
            }
        }

        let below_biome = self.get_biome(&below_pos);
        if below_biome.weather.has_precipitation() {
            let is_rain = below_biome.weather.warm_enough_to_rain(
                below_pos.0.x,
                below_pos.0.y,
                below_pos.0.z,
                self.sea_level,
            );
            let (below_block, below_state_id) = self.get_block_and_state_id(&below_pos);
            if matches!(
                below_block.id,
                pumpkin_data::BlockId::CAULDRON
                    | pumpkin_data::BlockId::WATER_CAULDRON
                    | pumpkin_data::BlockId::POWDER_SNOW_CAULDRON
            ) {
                crate::block::blocks::cauldron::CauldronBlock::handle_precipitation(
                    self,
                    &below_pos,
                    below_block.id,
                    below_state_id,
                    is_rain,
                );
            }
        }
    }

    fn should_freeze_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if biome
            .weather
            .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        if self.get_block_state_id(pos) != Block::WATER.default_state.id {
            return false;
        }
        let is_water = |neighbor: BlockPos| {
            !self.level.is_chunk_loaded(&neighbor.chunk_position())
                || pumpkin_data::tag::Taggable::has_tag(
                    self.get_fluid(&neighbor),
                    &pumpkin_data::tag::Fluid::MINECRAFT_WATER,
                )
        };
        !(is_water(pos.west())
            && is_water(pos.east())
            && is_water(pos.north())
            && is_water(pos.south()))
    }

    fn should_snow_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if !biome.weather.has_precipitation()
            || biome
                .weather
                .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        let (block, state) = self.get_block_and_state(pos);
        (state.is_air() || block == &Block::SNOW)
            && crate::block::blocks::snow::can_place_at(self, pos)
    }

    fn tick_thunder(self: &Arc<Self>, chunk_pos: Vector2<i32>) {
        let rand_value = rng().random::<i32>() >> 2;
        let random_pos = BlockPos(Vector3::new(
            (chunk_pos.x << 4) + (rand_value & 15),
            (rand_value >> 16) & 15,
            (chunk_pos.y << 4) + ((rand_value >> 8) & 15),
        ));
        let pos = self.find_lightning_target_around(random_pos);
        if !self.is_raining_at(&pos) {
            return;
        }
        let difficulty = crate::entity::mob::equipment::RegionalDifficulty::at(self, pos.to_f64());
        let is_trap = self.level_info.load().game_rules.spawn_mobs
            && rng().random::<f64>() < f64::from(difficulty.effective_difficulty) * 0.01
            && !pumpkin_data::tag::Taggable::has_tag(
                self.get_block(&pos.down()),
                &pumpkin_data::tag::Block::MINECRAFT_LIGHTNING_RODS,
            );
        if is_trap {
            let horse = crate::entity::r#type::from_type(
                &EntityType::SKELETON_HORSE,
                Vector3::new(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z)),
                self,
                uuid::Uuid::new_v4(),
            );
            if let Some(skeleton_horse) =
                horse
                    .cast_any()
                    .downcast_ref::<crate::entity::passive::skeleton_horse::SkeletonHorseEntity>()
            {
                skeleton_horse.set_trap(true);
                crate::entity::ageable::AgeableMob::set_age(skeleton_horse, 0);
            }
            self.spawn_entity(horse);
        }
        let bolt = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos.to_f64().add_raw(0.5, 0.0, 0.5),
            self,
            uuid::Uuid::new_v4(),
        );
        if let Some(lightning) = bolt
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            lightning.set_visual_only(is_trap);
        }
        self.spawn_entity(bolt);
    }

    fn find_lightning_target_around(&self, pos: BlockPos) -> BlockPos {
        let mut center = BlockPos(Vector3::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        ));
        if let Some(rod) = self.find_lightning_rod(center) {
            return rod;
        }
        let max_y = self.dimension.min_y + self.dimension.height - 1;
        let search = BoundingBox::new(
            Vector3::new(
                f64::from(center.0.x),
                f64::from(center.0.y),
                f64::from(center.0.z),
            ),
            Vector3::new(
                f64::from(center.0.x + 1),
                f64::from(max_y + 2),
                f64::from(center.0.z + 1),
            ),
        )
        .expand(3.0, 3.0, 3.0);
        let mut targets: Vec<BlockPos> = self
            .get_entities_at_box(&search)
            .iter()
            .filter_map(|entity| entity.get_living_entity().map(|_| entity.get_entity()))
            .chain(
                self.get_players_at_box(&search)
                    .iter()
                    .map(|player| &player.living_entity.entity),
            )
            .filter(|entity| entity.is_alive() && self.can_see_sky(&entity.block_pos.load()))
            .map(|entity| entity.block_pos.load())
            .collect();
        if !targets.is_empty() {
            return targets.swap_remove(rng().random_range(0..targets.len()));
        }
        if center.0.y == self.dimension.min_y - 1 {
            center = center.up_height(2);
        }
        center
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

    fn find_lightning_rod(&self, center: BlockPos) -> Option<BlockPos> {
        let (rod, _) = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .find_closest_where(center, LIGHTNING_ROD_SEARCH_RADIUS, |poi_type, rod_pos| {
                PoiType::from_name(poi_type) == Some(PoiType::LightningRod)
                    && rod_pos.squared_distance(&center)
                        <= LIGHTNING_ROD_SEARCH_RADIUS * LIGHTNING_ROD_SEARCH_RADIUS
                    && rod_pos.0.y
                        == self.get_heightmap_height(WorldSurface, rod_pos.0.x, rod_pos.0.z)
            })?;
        Some(rod.up())
    }

    pub fn get_world_age(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age
    }

    /// Vanilla `MinecraftServer.forceGameTimeSynchronization`.
    ///
    /// Broadcasts current overworld `getGameTime()` with an empty clock map.
    /// Must run before [`crate::world::time::LevelTime::tick`]: the client
    /// already advanced to this number in `ClientLevel.tickTime()`. Sending the
    /// post-increment value, or a clock snapshot, makes `getGameTime()` hold
    /// for two client ticks, so `Entity.limitPistonMovement` does not reset
    /// `pistonDeltas` and clips the second honey/piston step at ±0.51.
    pub fn force_game_time_synchronization(&self, server: &Server) {
        let level_time = self
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        level_time.send_game_time_sync(server);
    }

    pub fn get_time_of_day(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .time_of_day
    }

    pub fn set_time_of_day(&self, time: i64) {
        let level_time = {
            let mut guard = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.set_time(time);
            guard.clone()
        };
        level_time.send_time(self);
    }

    pub fn is_raining(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raining
    }

    pub fn is_raining_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos)
            && self
                .get_biome(pos)
                .weather
                .is_rain_at(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
    }

    pub fn has_precipitation_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos) && self.get_biome(pos).weather.has_precipitation()
    }

    /// Block check matches vanilla `ServerGamePacketListenerImpl.noBlocksAround` (inflated by
    /// `0.0625`, expanded `0.55` downward). The entity scan below the subject's feet stands in
    /// for vanilla's server-side `verticalCollisionBelow` on collidable entities (boats, shulkers,
    /// happy ghasts).
    #[must_use]
    pub fn no_blocks_around(&self, subject: &dyn EntityBase, bb: BoundingBox) -> bool {
        let inflated = bb.expand_all(0.0625);
        let check_box = BoundingBox::new(
            Vector3::new(inflated.min.x, inflated.min.y - 0.55, inflated.min.z),
            inflated.max,
        );
        let min = BlockPos::floored_v(check_box.min);
        let max = BlockPos::floored_v(check_box.max);
        if !self.has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z) {
            return false;
        }
        for pos in BlockPos::iterate(min, max) {
            if !self.get_block_state(&pos).is_air() {
                return false;
            }
        }
        let support_top = bb.min.y + 0.0625;
        let support_box = BoundingBox::new(
            Vector3::new(bb.min.x, check_box.min.y, bb.min.z),
            Vector3::new(bb.max.x, support_top, bb.max.z),
        );
        let subject_id = subject.get_entity().entity_id;
        for other in self
            .entity_index
            .query(self.entities.load_full(), support_box)
        {
            if other.get_entity().entity_id != subject_id && other.is_collidable(Some(subject)) {
                let other_bb = other.get_entity().bounding_box.load();
                if other_bb.max.y <= support_top && other_bb.intersects(&support_box) {
                    return false;
                }
            }
        }
        true
    }

    pub fn set_raining(&self, raining: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::WeatherChangeEvent::new(
                    world_arc, raining,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let mut weather = self
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if weather.raining != raining {
            let thunder = weather.thundering;
            weather.set_weather_parameters(self, 0, 0, raining, thunder);
        }
    }

    pub fn is_thundering(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thundering
    }

    fn can_have_weather(&self) -> bool {
        self.dimension.has_skylight
            && !self.dimension.has_ceiling
            && self.dimension != Dimension::THE_END
    }

    /// Thunder only counts while it rains, in a dimension that has weather.
    pub fn is_thunderstorm(&self) -> bool {
        self.can_have_weather() && self.is_raining() && self.is_thundering()
    }

    pub fn set_thundering(&self, thundering: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::ThunderChangeEvent::new(
                    world_arc, thundering,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let mut weather = self
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if weather.thundering != thundering {
            let raining = weather.raining;
            weather.set_weather_parameters(self, 0, 0, raining, thundering);
        }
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

        let crafting_data = pumpkin_protocol::bedrock::client::CCraftingData {
            recipes: crate::net::bedrock::recipe::crafting_data(&server.recipe_manager),
            clean_recipes: true,
        };
        if let Ok(data) = client.serialize_packet(&crafting_data) {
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
        let msg_comp = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_PLAYER_JOINED,
            translation::bedrock::MULTIPLAYER_PLAYER_JOINED,
            [TextComponent::text(player.gameprofile.name.clone())],
        )
        .color_named(NamedColor::Yellow);

        let mut event = PlayerJoinEvent::new(player.clone(), msg_comp);
        event = server.plugin_manager.fire(server, event).await;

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

    #[expect(clippy::too_many_lines)]
    pub async fn spawn_java_player(
        &self,
        base_config: &BasicConfiguration,
        player: &Arc<Player>,
        server: &Arc<Server>,
    ) {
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
            return;
        };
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
            let version = client.version.load();
            let mut tags = Vec::new();
            for &key in pumpkin_data::tag::RegistryKey::NETWORK_KEYS {
                if pumpkin_data::tag::get_registry_key_tags(version, key)
                    .is_some_and(|map| !map.is_empty())
                {
                    tags.push(key);
                }
            }
            let packet = pumpkin_protocol::java::client::play::CUpdateTagsPlay::new(&tags);
            client.send_packet(&packet).await;
        }

        let (position, yaw, pitch) = if player.has_played_before.load(Ordering::Relaxed) {
            let position = player.position();
            let yaw = player.get_entity().yaw.load(); //info.spawn_angle;
            let pitch = player.get_entity().pitch.load();

            (position, yaw, pitch)
        } else {
            let info = &self.level_info.load();
            let spawn_position = Vector2::new(info.spawn_x, info.spawn_z);
            let chunk_pos = Vector2::new(info.spawn_x >> 4, info.spawn_z >> 4);
            self.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
            let pos_y = self.spawn_y_at(spawn_position, info.spawn_y);

            let position = Vector3::new(
                f64::from(info.spawn_x) + 0.5,
                f64::from(pos_y),
                f64::from(info.spawn_z) + 0.5,
            );
            (position, info.spawn_yaw, info.spawn_pitch)
        };

        // Load chunks around the real spawn position before teleporting the client there.
        player.living_entity.entity.set_pos(position);
        player.living_entity.entity.set_rotation(yaw, pitch);
        player.living_entity.entity.last_pos.store(position);
        chunker::update_position(player);
        if !self.send_center_chunk(player).await {
            return;
        }

        debug!("Sending player teleport to {}", player.gameprofile.name);
        player.request_teleport(position, yaw, pitch);

        // Vanilla pairs after the teleport; range, watched section and chunk readiness need the spawn position.
        self.pair_new_player_with_tracked_entities(player);

        // Vanilla `level.addNewPlayer`: in-range viewers get the spawn from the tracker.
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);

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

            {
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

                let je_packet = CSetEquipment::new(existing_player.entity_id().into(), equipment);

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
        player.send_client_information();

        player.send_abilities_update();

        // Sync selected slot
        player.enqueue_set_held_item_packet(&CSetSelectedSlot::new(
            player.get_inventory().get_selected_slot() as i8,
        ));

        if client.version.load() >= JavaMinecraftVersion::V_1_20_2 {
            // Start waiting for level chunks. Sets the "Loading Terrain" screen (Added in 1.20.2)
            debug!("Sending waiting chunks to {}", player.gameprofile.name);
            client
                .send_packet(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0))
                .await;
        }

        self.worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .init_client(client);

        // Sends initial time
        player.send_time(self);

        // Sends initial scoreboard state
        server.initialize_scoreboard(player);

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
            client
                .enqueue_client_packet(&CGameEvent::new(GameEvent::BeginRaining, 0.0))
                .await;

            client
                .enqueue_client_packet(&CGameEvent::new(GameEvent::RainLevelChange, rain_level))
                .await;
            client
                .enqueue_client_packet(&CGameEvent::new(
                    GameEvent::ThunderLevelChange,
                    thunder_level,
                ))
                .await;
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
        self.send_player_equipment(player);
        player
            .living_entity
            .send_current_equipment_attribute_modifiers();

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
        self.announce_player_join(player, server).await;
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

    pub fn explode(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction));
        self.run_explosion(&explosion);
    }

    /// Explodes at `position` with `source` as the entity that exploded.
    pub fn explode_from(
        self: &Arc<Self>,
        source: &dyn EntityBase,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction))
            .with_source(source);
        self.run_explosion(&explosion);
    }

    pub fn explode_with_calculator(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
        damage_calculator: Option<Arc<dyn ExplosionDamageCalculator>>,
    ) {
        let mut explosion =
            Explosion::new(power, position, self.get_block_interaction(interaction));
        if let Some(calc) = damage_calculator {
            explosion = explosion.with_damage_calculator(calc);
        }
        self.run_explosion(&explosion);
    }

    #[must_use]
    pub fn get_block_interaction(&self, interaction: ExplosionInteraction) -> BlockInteraction {
        let game_rules = &self.level_info.load().game_rules;
        match interaction {
            ExplosionInteraction::None => BlockInteraction::Keep,
            ExplosionInteraction::Block => {
                Self::get_destroy_type(game_rules.block_explosion_drop_decay)
            }
            ExplosionInteraction::Mob => {
                if game_rules.mob_griefing {
                    Self::get_destroy_type(game_rules.mob_explosion_drop_decay)
                } else {
                    BlockInteraction::Keep
                }
            }
            ExplosionInteraction::Tnt => {
                Self::get_destroy_type(game_rules.tnt_explosion_drop_decay)
            }
            ExplosionInteraction::Trigger => BlockInteraction::TriggerBlock,
        }
    }

    #[must_use]
    pub const fn get_destroy_type(drop_decay: bool) -> BlockInteraction {
        if drop_decay {
            BlockInteraction::DestroyWithDecay
        } else {
            BlockInteraction::Destroy
        }
    }

    pub fn run_explosion(self: &Arc<Self>, explosion: &Explosion<'_>) {
        let position = explosion.center();
        let power = explosion.power();
        let Some(block_count) = explosion.explode_inner(self) else {
            return;
        };
        let particle = explosion.particle();
        let sound = IdOr::<SoundEvent>::Id(explosion.sound() as u16);
        for player in self.players.load().iter() {
            if player.position().squared_distance_to_vec(&position) > 4096.0 {
                continue;
            }
            player.try_send_client_packet(&CExplosion::new(
                position,
                power,
                block_count as i32,
                None,
                VarInt(particle as i32),
                sound.clone(),
            ));
        }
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
                        player.living_entity.entity.set_world(destination.clone());
                        destination.players.rcu(|current_list| {
                            let mut new_list = (**current_list).clone();
                            new_list.push(player.clone());
                            new_list
                        });
                        destination.update_sleeping_player_list();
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

        // Load chunks and send world info FIRST (before teleport packet)
        target_world.send_world_info(player);
        if !target_world.send_center_chunk(player).await {
            return;
        }

        // Send teleport packet after at least the center chunk was delivered
        player.request_teleport(position, yaw, pitch);

        target_world.refresh_java_player_for_bedrock(player).await;
    }

    /// Returns true if enough players are sleeping and we should skip the night.
    pub fn should_skip_night(&self) -> bool {
        let percentage = self.players_sleeping_percentage();
        let status = self
            .sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status.are_enough_sleeping(percentage)
            && status.are_enough_deep_sleeping(percentage, &self.players.load())
    }

    fn players_sleeping_percentage(&self) -> i64 {
        self.level_info
            .load()
            .game_rules
            .players_sleeping_percentage
    }

    /// Vanilla `ServerLevel.wakeUpAllPlayers`.
    fn wake_up_all_players(&self) {
        self.sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_all_sleepers();
        for player in self.players.load().iter() {
            if player.is_sleeping() {
                player.stop_sleep_in_bed(false, false);
            }
        }
    }

    #[must_use]
    pub fn can_sleep_through_nights(&self) -> bool {
        self.players_sleeping_percentage() <= 100
    }

    /// Recounts sleeping players and announces the change, as vanilla
    /// `ServerLevel.updateSleepingPlayerList` does.
    pub fn update_sleeping_player_list(&self) {
        let players = self.players.load();
        if players.is_empty() {
            return;
        }
        let percentage = self.players_sleeping_percentage();
        let message = {
            let mut status = self
                .sleep_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !status.update(&players) || !self.can_sleep_through_nights() {
                return;
            }
            if status.are_enough_sleeping(percentage) {
                TextComponent::translate(translation::java::SLEEP_SKIPPING_NIGHT, [])
            } else {
                TextComponent::translate(
                    translation::java::SLEEP_PLAYERS_SLEEPING,
                    [
                        TextComponent::text(status.amount_sleeping().to_string()),
                        TextComponent::text(status.sleepers_needed(percentage).to_string()),
                    ],
                )
            }
        };
        for player in players.iter() {
            player.send_system_message_raw(&message, true);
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

                if let Some(entities) = world.activate_entity_chunk(&chunk) {
                    for entity in entities {
                        player.try_restore_vehicle(&entity);
                    }
                } else {
                    // Already live for other watchers: pair this player now so
                    // spawn packets and vehicle restore do not wait on a tracker tick.
                    world
                        .entity_tracker
                        .update_player_chunks(&player, &world, &[position]);
                }
            }

            #[cfg(debug_assertions)]
            debug!("Chunks queued after {}ms", inst.elapsed().as_millis());
        });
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

    /// Requests and activates an entity chunk asynchronously so restored raids do not wait
    /// on player view-distance requests (and never re-enter `raids_tick_lock` synchronously).
    pub(crate) fn request_raid_entity_chunk(self: &Arc<Self>, pos: Vector2<i32>) {
        if self
            .level
            .get_entity_chunk_sync(&pos)
            .is_some_and(|chunk| chunk.live.load(Ordering::Acquire))
        {
            return;
        }
        {
            let mut pending = self
                .pending_raid_entity_chunks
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
                let chunk = world.level.get_entity_chunk(pos).await;
                if world.level.is_chunk_loaded(&pos) {
                    world.activate_entity_chunk(&chunk);
                }
                world
                    .pending_raid_entity_chunks
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&pos);
            })
            .is_none()
        {
            self.pending_raid_entity_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pos);
        }
    }

    /// Makes saved entities in a loaded chunk live once.
    pub(crate) fn activate_entity_chunk(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let mut data = chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if chunk.live.load(Ordering::Acquire) {
            return None;
        }

        let entity_nbts = std::mem::take(&mut *data);
        let mut entities = Vec::new();
        for entity_nbt in &entity_nbts {
            let Some(root) = load_entity_from_nbt(entity_nbt, Vector3::default(), self) else {
                continue;
            };
            for entity in self_and_passengers(&root) {
                match entity.get_mob() {
                    Some(mob) => mob.mob_init_data_tracker(),
                    None => entity.init_data_tracker(),
                }

                entity.clear_motion_on_chunk_load();
                let is_restored_raider = entity
                    .get_mob()
                    .and_then(|mob| mob.as_raider())
                    .is_some_and(|raider| raider.get_raider_data().raid_id.load().is_some());
                if is_restored_raider {
                    let _raids_tick = self
                        .raids_tick_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if self.add_entity_silent(entity.clone()) {
                        if let Some(raider) = entity.get_mob().and_then(|mob| mob.as_raider()) {
                            raider.register_restored_raid_membership();
                        }
                        entities.push(entity);
                    }
                } else if self.add_entity_silent(entity.clone()) {
                    entities.push(entity);
                }
            }
        }
        chunk.live.store(true, Ordering::Release);
        // An in-flight save may still need the dormant records or be flushing them.
        if self.dimension_data_save_lock.try_lock().is_err() {
            *data = entity_nbts;
        }
        Some(entities)
    }

    /// Gets a `Player` by an entity id
    pub fn get_player_by_id(&self, id: i32) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_id(&self.players.load_full(), id)
            .inspect(|_| entity_islands::check_reached(id))
    }

    /// Fires the event built by `event`, or returns `None` without building it when no plugin listens.
    pub fn plugin_event<E: Payload + 'static>(&self, event: impl FnOnce() -> E) -> Option<E> {
        let server = self.server.upgrade()?;
        if !server.plugin_manager.has_handlers::<E>() {
            return None;
        }
        Some(server.plugin_manager.fire_blocking(&server, event()))
    }

    /// Whether a plugin cancelled the event, see [`Self::plugin_event`].
    pub fn cancelled_by_plugin<E: Payload + Cancellable + 'static>(
        &self,
        event: impl FnOnce() -> E,
    ) -> bool {
        self.plugin_event(event)
            .is_some_and(|event| event.cancelled())
    }

    pub(crate) fn get_entity_or_part(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        self.get_entity_by_id(id)
            .or_else(|| self.entity_index.part_by_id(&self.entities.load_full(), id))
    }

    /// Gets an entity by an entity id
    pub fn get_entity_by_id(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        if let Some(entity) = self.entity_index.by_id(&self.entities.load_full(), id) {
            entity_islands::check_reached(id);
            return Some(entity);
        }
        if let Some(player) = self
            .entity_index
            .player_by_id(&self.players.load_full(), id)
        {
            entity_islands::check_reached(id);
            return Some(player as Arc<dyn EntityBase>);
        }
        None
    }

    /// Gets a `Player` by a username
    pub fn get_player_by_name(&self, name: &str) -> Option<Arc<Player>> {
        for player in self.players.load().iter() {
            if player.gameprofile.name.eq_ignore_ascii_case(name) {
                return Some(player.clone());
            }
        }
        None
    }

    // Gets all entities at a Box
    pub fn get_all_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(self.entities.load_full(), *aabb)
            .chain(
                self.entity_index
                    .query_players(self.players.load_full(), *aabb)
                    .map(|p| p as Arc<dyn EntityBase>),
            )
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    // Gets all non Player entities at a Box
    pub fn get_entities_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(self.entities.load_full(), *aabb)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    /// Non-player entities at a box whose type passes `matches`, in list order.
    pub fn get_entities_of_type_at_box(
        &self,
        aabb: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query_types(self.entities.load_full(), *aabb, matches)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    // Gets all Player entities at a Box
    pub fn get_players_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<Player>> {
        self.entity_index
            .query_players(self.players.load_full(), *aabb)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
            .collect()
    }

    /// Retrieves a player by their unique UUID.
    ///
    /// This function searches the world's active player list for a player with the specified UUID.
    /// If found, it returns an `Arc<Player>` reference to the player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the player to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not.
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_uuid(&self.players.load_full(), id)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
    }

    /// Retrieves an entity by their unique UUID.
    ///
    /// This function searches the world's entities for one with the specified UUID.
    /// If found, it returns an `Arc<dyn EntityBase>` reference to that entity. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the entity to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<dyn EntityBase>>` containing the player if found, or `None` if not.
    pub fn get_entity_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<dyn EntityBase>> {
        self.entity_index
            .by_uuid(&self.entities.load_full(), id)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .or_else(|| {
                self.get_player_by_uuid(id)
                    .map(|player| player as Arc<dyn EntityBase>)
            })
    }

    /// Gets a list of players whose location equals the given position in the world.
    ///
    /// It iterates through the players in the world and checks their location. If the player's location matches the
    /// given position, it will add this to a `Vec` which it later returns. If no
    /// player was found in that position, it will just return an empty `Vec`.
    ///
    /// # Arguments
    ///
    /// * `position`: The position the function will check.
    pub fn get_players_by_pos(&self, position: BlockPos) -> Vec<Arc<Player>> {
        self.players
            .load()
            .iter()
            .filter_map(|player| {
                let player_block_pos = player.get_entity().block_pos.load().0;
                (position.0.x == player_block_pos.x
                    && position.0.y == player_block_pos.y
                    && position.0.z == player_block_pos.z)
                    .then(|| Arc::clone(player))
            })
            .collect::<_>()
    }

    /// Gets the nearby players around a given world position.
    /// It "creates" a sphere and checks if whether players are inside
    /// and returns a `HashMap` where the UUID is the key and the `Player`
    /// object is the value.
    ///
    /// # Arguments
    /// * `pos`: The center of the sphere.
    /// * `radius`: The radius of the sphere. The higher the radius, the more area will be checked (in every direction).
    pub fn get_nearby_players(&self, pos: Vector3<f64>, radius: f64) -> Vec<Arc<Player>> {
        let radius_squared = radius.powi(2);

        self.players
            .load()
            .iter()
            .filter_map(|player| {
                let player_pos = player.get_entity().pos.load();
                (player_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                    entity_islands::check_reached(player.entity_id());
                    player.clone()
                })
            })
            .collect()
    }

    pub fn get_nearby_entities(
        &self,
        pos: Vector3<f64>,
        radius: f64,
    ) -> HashMap<uuid::Uuid, Arc<dyn EntityBase>> {
        let radius_squared = radius.powi(2);

        self.entities
            .load()
            .iter()
            .filter_map(|entity| {
                let entity_pos = entity.get_entity().pos.load();
                (entity_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                    entity_islands::check_reached(entity.get_entity().entity_id);
                    (entity.get_entity().entity_uuid, entity.clone())
                })
            })
            .collect()
    }

    /// Closest player that satisfies `predicate`. Unlike [`Self::get_closest_player`], a nearer
    /// player failing the predicate does not hide a farther one that passes it.
    pub fn get_nearest_player(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        predicate: impl Fn(&Arc<Player>) -> bool,
    ) -> Option<Arc<Player>> {
        self.get_nearby_players(pos, radius)
            .into_iter()
            .filter(|player| predicate(player))
            .min_by(|a, b| {
                a.get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&pos)
                    .total_cmp(&b.get_entity().pos.load().squared_distance_to_vec(&pos))
            })
    }

    /// Closest entity that satisfies `predicate`. See [`Self::get_nearest_player`] for why this is
    /// not [`Self::get_closest_entity`] followed by a check.
    pub fn get_nearest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
        predicate: impl Fn(&Arc<dyn EntityBase>) -> bool,
    ) -> Option<Arc<dyn EntityBase>> {
        self.get_nearby_entities(pos, radius)
            .into_values()
            .filter(|entity| {
                entity_types.is_none_or(|types| types.contains(&entity.get_entity().entity_type))
                    && predicate(entity)
            })
            .min_by(|a, b| {
                a.get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&pos)
                    .total_cmp(&b.get_entity().pos.load().squared_distance_to_vec(&pos))
            })
    }

    pub fn get_closest_player(&self, pos: Vector3<f64>, radius: f64) -> Option<Arc<Player>> {
        self.get_nearest_player(pos, radius, |_| true)
    }

    /// Gets the closest entity to a position, with optional filtering by entity type.
    ///
    /// # Arguments
    ///
    /// * `pos` - The position to search around.
    /// * `radius` - The radius to search within.
    /// * `entity_types` - Optional array of entity types to filter by. If None, all entity types are included.
    ///
    /// # Returns
    ///
    /// The closest entity that matches the filter criteria, or None if no entities are found.
    pub fn get_closest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
    ) -> Option<Arc<dyn EntityBase>> {
        self.get_nearest_entity(pos, radius, entity_types, |_| true)
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition and are
    /// present in the provided [`BoundingBox`].
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `bounding_box`: The bounding box to filter any added entities.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_in_box_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        bounding_box: BoundingBox,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        for player in self
            .entity_index
            .query_players(self.players.load_full(), bounding_box)
        {
            if predicate(player.as_ref()) {
                entity_islands::check_reached(player.entity_id());
                list.push(player);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
        for entity in self
            .entity_index
            .query(self.entities.load_full(), bounding_box)
        {
            if predicate(entity.as_ref()) {
                entity_islands::check_reached(entity.get_entity().entity_id);
                list.push(entity);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition.
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        // Loop the players.
        for player in self.players.load().iter() {
            if !predicate(player.as_ref()) {
                continue;
            }
            entity_islands::check_reached(player.entity_id());
            // We add the player to the list.
            list.push(player.clone());
            // Check if the list is too big.
            if list.len() > max_list_capacity {
                return;
            }
        }
        // Same with entities.
        for entity in self.entities.load().iter() {
            if !predicate(entity.as_ref()) {
                continue;
            }
            entity_islands::check_reached(entity.get_entity().entity_id);
            list.push(entity.clone());
            if list.len() > max_list_capacity {
                return;
            }
            // TODO: Implement ender dragon handling
        }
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
        self.players.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        self.update_sleeping_player_list();
        // Entity tracking starts in the spawn path, after the tab list reached viewers.
        if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            self.broadcast_new_player(player, Some(player.gameprofile.id));
            self.entity_tracker
                .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);
        }
        Ok(())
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

    // A kick can be cancelled, so check the destination before detaching from the old world.
    pub(crate) async fn can_enter_chunk(&self, player: &Player, position: Vector3<f64>) -> bool {
        !matches!(player.client.as_ref(), ClientPlatform::Java(_))
            || self
                .level
                .try_get_or_fetch_chunk(BlockPos::floored_v(position).chunk_position(), |_| ())
                .await
                .is_some()
    }

    /// Sends the centre chunk ahead of the teleport and records it as held.
    pub async fn send_center_chunk(&self, player: &Player) -> bool {
        let ClientPlatform::Java(java_client) = player.client.as_ref() else {
            return true;
        };
        let center_chunk = player.get_entity().chunk_pos.load();
        let epoch = player.chunk_send_epoch.load(Ordering::Relaxed);
        let Some(chunk) = self
            .level
            .try_get_or_fetch_chunk(center_chunk, Arc::clone)
            .await
        else {
            player.kick(
                crate::net::DisconnectReason::Kicked,
                &TextComponent::text("Could not load the destination chunk."),
            );
            return false;
        };
        // A cancelled or deferred center send keeps the chunk pending. The batch path
        // fires `ChunkSend` again and parks the chunk for a later retry if cancelled there.
        if java_client
            .send_chunks(&[chunk])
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
        let mut removed_player = Self::take_from_list(&self.players, player);
        // Out of the level already, so only the tab list entry goes.
        let left_credits = removed_player.is_none() && self.leave_credits(player);
        if left_credits {
            removed_player = Some(player.clone());
        } else if let Some(ref player) = removed_player {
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

                    if !event.cancelled {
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
            removed = new_list
                .iter()
                .position(|p| p.gameprofile.id == player.gameprofile.id)
                .map(|pos| new_list.remove(pos));
            new_list
        });
        removed
    }

    /// Vanilla `ServerPlayer.showEndCredits` -> `removePlayerImmediately`: the player
    /// leaves the level for the credits, but keeps its tab list entry. Returns false if
    /// it was not in this world.
    pub fn take_player_out_for_credits(&self, player: &Arc<Player>) -> bool {
        let Some(player) = Self::take_from_list(&self.players, player) else {
            return false;
        };
        self.entity_tracker
            .remove_entity(player.as_ref() as &dyn EntityBase, self);
        self.broadcast_editioned(
            &CRemoveEntities::new(&[player.entity_id().into()]),
            &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
        );
        self.players_in_credits.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        true
    }

    /// Puts a player watching the credits back into this world where it stands, when
    /// the credits did not take it elsewhere. Returns false if it was not watching them.
    pub fn bring_back_from_credits(&self, player: &Arc<Player>) -> bool {
        if !self.leave_credits(player) {
            return false;
        }
        self.players.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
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

    #[expect(clippy::needless_pass_by_value)]
    pub fn spawn_entity_non_save(&self, entity: Arc<dyn EntityBase>) {
        let _base_entity = entity.get_entity();
        self.entity_tracker.add_entity(&entity, self);
        self.spawn_state.load().add_entity(self, entity.as_ref());

        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.push(entity.clone());
            new_entities
        });
        self.record_tick_spawn(entity.get_entity().entity_id);
        self.add_pending_riders(&entity);
    }

    /// Records the sequential order of an entity spawned while an entity ticks.
    fn record_tick_spawn(&self, entity_id: i32) {
        if let Some(order) = order::next_entity_order() {
            self.tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((order, entity_id));
        }
    }

    /// Moves entities spawned by islands into sequential order, which is their next tick order.
    fn order_tick_spawns(&self) {
        let mut spawns = std::mem::take(
            &mut *self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if spawns.len() < 2 {
            return;
        }
        spawns.sort_unstable();
        let rank: FxHashMap<i32, usize> = spawns
            .iter()
            .enumerate()
            .map(|(rank, (_, entity_id))| (*entity_id, rank))
            .collect();
        self.entities.rcu(|current_entities| {
            let (mut spawned, mut kept): (Vec<_>, Vec<_>) = current_entities
                .iter()
                .cloned()
                .partition(|entity| rank.contains_key(&entity.get_entity().entity_id));
            spawned.sort_by_key(|entity| rank[&entity.get_entity().entity_id]);
            kept.append(&mut spawned);
            kept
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
        let mut event = crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent::new(
            entity.get_entity().entity_id,
            entity.get_entity().entity_type.id.to_string(),
            entity.get_entity().pos.load(),
            self.clone(),
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return false;
        }

        entity.init_data_tracker();
        self.add_entity_with(entity, before_spawn)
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
        self.add_entity_with(entity, || true)
    }

    #[expect(clippy::needless_pass_by_value)]
    fn add_entity_with(
        &self,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
    ) -> bool {
        let base_entity = entity.get_entity();
        if base_entity.removed.load(Ordering::Acquire) {
            return false;
        }

        // Atomically reserve the UUID against concurrent spawns, existing entities, and online
        // players before touching `spawn_state` or `entity_tracker`. Keeping insertion into
        // `self.entities` last guarantees `remove_entity` cannot outrun tracker registration.
        let Some(pending_guard) =
            self.entity_index
                .try_claim_entity_uuid(base_entity.entity_uuid, || {
                    self.entities
                        .load()
                        .iter()
                        .any(|e| e.get_entity().entity_uuid == base_entity.entity_uuid)
                        || self
                            .players
                            .load()
                            .iter()
                            .any(|p| p.get_entity().entity_uuid == base_entity.entity_uuid)
                })
        else {
            return false;
        };

        if !before_spawn() {
            return false;
        }

        // The entity stays live-only: it is written to its chunk's saved data on
        // unload (see `save_entities_by_chunk`), never at spawn, so it can't be both live and
        // serialized at once (which would double it on the next reload).
        self.spawn_state.load().add_entity(self, entity.as_ref());
        self.entity_tracker.add_entity(&entity, self);
        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.push(entity.clone());
            new_entities
        });
        drop(pending_guard);
        self.record_tick_spawn(base_entity.entity_id);
        self.add_pending_riders(&entity);
        true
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
        let registered = self.get_entity_by_id(entity.get_entity().entity_id);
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
        }
        let passengers = base_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            base_entity.remove_passenger(passenger.get_entity().entity_id);
        }

        self.spawn_state.load().remove_entity(self, entity);
        self.entity_tracker.remove_entity(entity, self);
        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.retain(|e| e.get_entity().entity_id != base_entity.entity_id);
            new_entities
        });
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().finish_removal(mob);
        }
        true
    }

    pub(crate) fn entity_chunks_to_clean(&self) -> Vec<Vector2<i32>> {
        let active = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut chunks = self.level.clean_memory();
        chunks.retain(|pos| !active.contains(pos));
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
        let chunks_set: FxHashSet<_> = chunks
            .into_iter()
            .map(|c| *c.borrow())
            .filter(|pos| !active.contains(pos) && !self.level.is_chunk_retained(pos))
            .collect();
        if chunks_set.is_empty() {
            return;
        }
        let mut entities_to_remove = Vec::new();

        self.entities.rcu(|current_entities| {
            entities_to_remove.clear();
            let mut new_entities = (**current_entities).clone();
            new_entities.retain(|entity| {
                let pos = saved_chunk_pos(entity.as_ref());
                if chunks_set.contains(&pos) {
                    entities_to_remove.push(entity.clone());
                    false
                } else {
                    true
                }
            });
            new_entities
        });

        self.save_entities_by_chunk(&entities_to_remove, chunks_set.iter().copied(), true)
            .await;
        drop(save_guard);

        for entity in entities_to_remove {
            let base = entity.get_entity();
            if base
                .removal_reason
                .compare_exchange(None, Some(RemovalReason::UnloadedToChunk))
                .is_ok()
            {
                base.removed.store(true, Ordering::Release);
            }
            self.entity_tracker.remove_entity(entity.as_ref(), self);
            self.spawn_state.load().remove_entity(self, entity.as_ref());
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().finish_removal(mob);
            }
        }

        for chunk_pos in &chunks_set {
            // A watcher may have activated the chunk while its entities were being saved.
            if self.level.is_chunk_watched(chunk_pos) {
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
        let change = self
            .write_block_state_if(position, block_state_id, flags, |_| true)
            .unwrap_or(BlockStateChange {
                rebuilt_chest: false,
                previous: Block::AIR.default_state.id,
                outgoing_entity: None,
                placed_entity: None,
            });
        self.on_block_state_set(position, change, block_state_id, flags)
    }

    /// Defers removal callbacks and shape updates until every summon cell is cleared.
    pub(crate) fn clear_summon_blocks(
        self: &Arc<Self>,
        cells: &[(BlockPos, BlockStateId)],
    ) -> bool {
        // Competing summons must claim the same solid cell first, regardless of orientation.
        let mut ordered = cells.to_vec();
        ordered.sort_unstable_by_key(|(pos, _)| (pos.0.x, pos.0.y, pos.0.z));
        let air = BlockStateId::AIR;
        let flags = BlockFlags::NOTIFY_LISTENERS;
        let mut changes: Vec<(BlockPos, BlockStateChange, Option<SkullRecord>)> =
            Vec::with_capacity(ordered.len());
        for (pos, expected) in ordered {
            let mut record = None;
            let Some(change) = self.write_block_state(
                &pos,
                air,
                flags,
                BlockEntityWrite::IfChanged,
                |state, chunk| {
                    if state != expected {
                        return false;
                    }
                    // Promote saved skulls before capturing their plugin data.
                    if state.to_block().has_block_entity() {
                        self.resolve_block_entity(chunk, &pos, state, BlockEntityMode::Existing);
                        let raw = chunk
                            .pending_block_entities
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(&pos)
                            .cloned()
                            .unwrap_or_default();
                        let custom = self
                            .custom_block_entity_data
                            .get(&pos)
                            .map(|data| data.clone());
                        record = Some(SkullRecord { raw, custom });
                    }
                    true
                },
            ) else {
                // No callbacks have run. Leave any intervening placement alone.
                for (pos, change, record) in changes {
                    let saved = change.outgoing_entity.zip(record).map(|(entity, record)| {
                        let (nbt, custom) = record.restore(entity.as_ref());
                        (entity, nbt, custom)
                    });
                    self.write_block_state(
                        &pos,
                        change.previous,
                        flags,
                        BlockEntityWrite::IfChanged,
                        |state, chunk| {
                            if state != air {
                                return false;
                            }
                            // Reinstall the same skull under the section lock so no temporary
                            // owner or placement notification escapes a failed summon.
                            if let Some((entity, nbt, custom)) = saved {
                                let mut pending = chunk
                                    .pending_block_entities
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                pending.insert(pos, nbt);
                                // The same Arc becomes live again. Identity alone cannot
                                // invalidate a snapshot captured before the rollback.
                                chunk
                                    .block_entity_snapshot_revision
                                    .fetch_add(1, Ordering::Release);
                                if let Some(data) = custom {
                                    self.custom_block_entity_data.insert(pos, data);
                                }
                                self.block_entities
                                    .entry(pos.chunk_position())
                                    .or_default()
                                    .insert(pos, entity);
                            }
                            true
                        },
                    );
                }
                return false;
            };
            changes.push((pos, change, record));
        }
        // A shape update can run plugins that place a new block entity in a cleared cell.
        for (pos, change, _) in changes {
            self.on_block_state_set(&pos, change, air, flags | BlockFlags::UPDATE_KNOWN_SHAPE);
        }
        for &(pos, previous) in cells {
            if previous != air && self.get_block_state_id_if_loaded(&pos) == Some(air) {
                self.update_block_neighbors(&pos, previous, air, flags, false);
            }
        }
        true
    }

    /// `set_block_state`, but only when `condition` accepts the current state. The check and
    /// the write are atomic, so a block another task placed in between is never overwritten.
    /// The condition runs under the section lock and, for incoming POIs, the POI
    /// lock. It must not re-enter either one.
    /// Returns the replaced state, or `None` when nothing was written.
    pub fn set_block_state_if(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl Fn(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        let change = self.write_block_state_if(position, block_state_id, flags, condition)?;
        Some(self.on_block_state_set(position, change, block_state_id, flags))
    }

    /// Captures the owner before callbacks so delayed placement data cannot reach a successor.
    pub(crate) fn place_block_state_if(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl Fn(BlockStateId) -> bool,
    ) -> Option<BlockPlacement> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        let change = self.write_block_state(
            position,
            block_state_id,
            flags,
            BlockEntityWrite::Ensure,
            |state, _| condition(state),
        )?;
        let entity = change.placed_entity.clone();
        let previous = self.on_block_state_set(position, change, block_state_id, flags);
        Some(BlockPlacement { previous, entity })
    }

    fn write_block_state_if(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl Fn(BlockStateId) -> bool,
    ) -> Option<BlockStateChange> {
        self.write_block_state(
            position,
            block_state_id,
            flags,
            BlockEntityWrite::IfChanged,
            |state, _| condition(state),
        )
    }

    /// Captures the entity for a new block before callbacks can replace it.
    fn write_block_state(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        write: BlockEntityWrite,
        condition: impl FnOnce(BlockStateId, &ChunkData) -> bool,
    ) -> Option<BlockStateChange> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        // A new POI must not inherit a previous occupant's claims, even if its removal
        // is still waiting to update the index. Take the POI lock before the chunk lock.
        let lock_poi = || {
            self.portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let mut rebuilt_chest = None;
        // Conditions and activation must not dispatch callbacks while the POI lock is held.
        let incoming =
            PoiType::from_state_id(block_state_id.as_u16()).map(|kind| (kind, lock_poi()));
        let change = self
            .level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let mut outgoing_entity = None;
                let mut placed_entity = None;
                let replaced_block_state_id = chunk.set_block_absolute_y_if(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                    block_state_id,
                    |previous| {
                        if !condition(previous, chunk) {
                            return false;
                        }
                        let activate = !matches!(write, BlockEntityWrite::IfChanged);
                        let from_template = matches!(write, BlockEntityWrite::Template(_));
                        if let BlockEntityWrite::Template(nbt) = write {
                            // Even an identical state may replace the inventory. Install the
                            // record before activation and before any close listener can run.
                            self.detach_block_entity(chunk, position);
                            if let Some(nbt) = nbt {
                                chunk
                                    .pending_block_entities
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .insert(*position, nbt);
                                chunk.mark_dirty(true);
                            }
                        } else if previous.to_block_id() != block_state_id.to_block_id()
                            && block_entity_type_name(previous).is_some()
                            && !should_changed_state_keep_block_entity(previous, block_state_id)
                        {
                            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                                outgoing_entity = self.resolve_block_entity(
                                    chunk,
                                    position,
                                    previous,
                                    BlockEntityMode::Existing,
                                );
                            }
                            self.detach_block_entity(chunk, position);
                        }
                        if activate || previous != block_state_id {
                            placed_entity = self.resolve_block_entity(
                                chunk,
                                position,
                                block_state_id,
                                BlockEntityMode::Activate {
                                    from_template,
                                    rebuilt_chest: &mut rebuilt_chest,
                                },
                            );
                        }
                        true
                    },
                )?;
                // Mark chunk dirty if it isn't already
                if replaced_block_state_id != block_state_id && !chunk.is_dirty() {
                    chunk.mark_dirty(true);
                }
                Some(BlockStateChange {
                    rebuilt_chest: rebuilt_chest.is_some(),
                    previous: replaced_block_state_id,
                    outgoing_entity,
                    placed_entity,
                })
            })
            .flatten()?;
        let old = PoiType::from_state_id(change.previous.as_u16());
        if let Some((kind, mut poi)) = incoming {
            if old != Some(kind) {
                poi.remove(position);
                poi.add_poi(*position, kind);
            }
        } else if old.is_some() {
            let mut poi = lock_poi();
            // A later placement can win the index lock before this removal.
            if self
                .get_block_state_id_if_loaded(position)
                .is_some_and(|id| PoiType::from_state_id(id.as_u16()).is_none())
            {
                poi.remove(position);
            }
        }
        Some(change)
    }

    fn on_block_state_set(
        self: &Arc<Self>,
        position: &BlockPos,
        change: BlockStateChange,
        mut block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        let replaced_block_state_id = change.previous;
        if !flags.contains(BlockFlags::FORCE_STATE) && replaced_block_state_id == block_state_id {
            if change.rebuilt_chest && flags.intersects(BlockFlags::NOTIFY_ALL) {
                self.refresh_rebuilt_chest(position);
            }
            return block_state_id;
        }

        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        let is_new_block = old_block != new_block;
        let block_moved = flags.contains(BlockFlags::MOVED);

        if let Some(entity) = change.outgoing_entity {
            entity.pre_remove_side_effects(self, replaced_block_state_id);
            entity.on_block_replaced(self, position);
            let Some(current) = self.get_block_state_id_if_loaded(position) else {
                return replaced_block_state_id;
            };
            if current.to_block() != new_block
                || (block_entity_type_name(current).is_some()
                    && !self.matches_block_entity_owner(
                        position,
                        current,
                        change.placed_entity.as_ref(),
                    ))
            {
                // The nested write only saw the intermediate state, not the departing block entity.
                if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                    self.send_block_updated(position, replaced_block_state_id, current);
                }
                self.update_block_neighbors(
                    position,
                    replaced_block_state_id,
                    current,
                    flags,
                    false,
                );
                self.update_block_lighting(position, replaced_block_state_id, current);
                if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved {
                    self.update_neighbour_for_output_signal(position, old_block);
                }
                return replaced_block_state_id;
            }
            // A same-block update skips placement, so finish it with the latest state.
            block_state_id = current;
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

        if is_new_block && !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK) {
            self.on_block_placed(
                position,
                new_block,
                change.placed_entity.as_ref(),
                replaced_block_state_id,
                block_moved,
            );
        }

        // Level.java setBlock
        if self.get_block_state_id(position) == block_state_id {
            if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                self.send_block_updated(position, replaced_block_state_id, block_state_id);
            }

            self.update_block_neighbors(
                position,
                replaced_block_state_id,
                block_state_id,
                flags,
                change.rebuilt_chest && !is_new_block,
            );
        }

        self.update_block_lighting(position, replaced_block_state_id, block_state_id);
        replaced_block_state_id
    }

    fn update_block_neighbors(
        self: &Arc<Self>,
        position: &BlockPos,
        replaced_block_state_id: BlockStateId,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        rebuilt_chest: bool,
    ) {
        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) {
            self.update_neighbors_at(position, old_block, None);
            if block_state_id.has_analog_output_signal() {
                if rebuilt_chest {
                    self.for_each_input_comparator(position, block_state_id, |target| {
                        self.update_neighbor(target, new_block);
                    });
                } else {
                    self.update_neighbour_for_output_signal(position, new_block);
                }
            }
        } else if rebuilt_chest && flags.contains(BlockFlags::NOTIFY_LISTENERS) {
            self.refresh_rebuilt_chest(position);
        }

        if !flags.intersects(BlockFlags::MOVED | BlockFlags::UPDATE_KNOWN_SHAPE) {
            let mut neighbour_update_flags = flags;
            neighbour_update_flags.remove(BlockFlags::NOTIFY_NEIGHBORS);
            neighbour_update_flags.remove(BlockFlags::SKIP_DROPS);
            self.block_registry.prepare(
                self,
                position,
                old_block,
                replaced_block_state_id,
                neighbour_update_flags,
            );
            self.block_registry
                .update_neighbors(self, position, neighbour_update_flags);
            self.block_registry.prepare(
                self,
                position,
                new_block,
                block_state_id,
                neighbour_update_flags,
            );
        }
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
    fn on_block_placed(
        self: &Arc<Self>,
        position: &BlockPos,
        new_block: &Block,
        placed_entity: Option<&Arc<dyn BlockEntity>>,
        replaced_block_state_id: BlockStateId,
        moved: bool,
    ) {
        let Some(block_state_id) = self.block_registry.on_placed(
            self,
            new_block,
            placed_entity,
            position,
            replaced_block_state_id,
            moved,
        ) else {
            return;
        };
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
        self.break_block_inner(position, Some(player), flags, None, None, Some(tool))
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

    fn player_will_destroy(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        broken_block_state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        mining: bool,
        owner: &mut Option<Arc<dyn BlockEntity>>,
    ) -> Option<&'static BlockState> {
        let broken_block_state =
            crate::block::blocks::decorated_pot::DecoratedPotBlock::player_will_destroy(
                self,
                position,
                broken_block,
                broken_block_state,
                cause,
                owner,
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
        let mut owner = if broken_block == &Block::CREAKING_HEART {
            self.get_block_entity(position)
        } else {
            self.get_existing_block_entity(position)
        };
        let state_id = broken_block_state.id;
        let experience = self.fire_block_break_event(
            position,
            broken_block,
            state_id,
            cause,
            owner.as_deref(),
            &mut flags,
        )?;
        let broken_block_state = self.player_will_destroy(
            position,
            broken_block,
            broken_block_state,
            cause,
            mining_tool.is_some(),
            &mut owner,
        )?;
        let infested = broken_block.id.host_by_infested().is_some();
        let tool = mining_tool
            .cloned()
            .or_else(|| cause.map(|player| player.inventory().held_item()));
        let drops = !flags.contains(BlockFlags::SKIP_DROPS);
        let release = infested && drops && !cause.is_some_and(|player| player.is_creative());
        let params = loot::LootContextParameters {
            world: Some(self),
            tool: tool.clone().filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(if breaker.is_some() {
                position.to_centered_f64()
            } else {
                position.to_f64()
            }),
            broken_block: Some(loot::BrokenBlock {
                position: *position,
                entity: owner.clone(),
            }),
            this_entity: breaker,
            killed_by_player: Some(cause.is_some()),
            ..Default::default()
        };
        let (broken_state_id, new_state_id) = if broken_block == &Block::CREAKING_HEART {
            let removed = self.remove_creaking_heart(position, state_id, flags, owner.as_ref(), |entity| {
                if let Some(player) = cause {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::player_will_destroy(
                        self, position, entity, player, experience,
                    );
                }
            })?;
            if drops {
                let items = crate::block::roll_loot(self, broken_block, position, &params);
                crate::block::drop_rolled_loot(self, broken_block, position, true, &params, items);
            }
            removed
        } else {
            self.replace_broken_block_state(
                position,
                broken_block_state.id,
                flags,
                drops,
                cause.is_some(),
                &params,
            )?
        };
        if release {
            let spawn_tool = tool.as_ref().unwrap_or(ItemStack::EMPTY);
            InfestedBlock::spawn_after_break(self, position, spawn_tool);
        }
        if let Some(player) = cause.filter(|player| !player.is_creative())
            && let Some(entity) = owner
            && let Some(tool) = tool
        {
            entity.on_player_destroyed(self, broken_state_id, player, &tool);
        }
        self.broadcast_destroy_block_particles(position, broken_state_id, new_state_id, cause);
        if broken_state_id != new_state_id {
            let actual_broken_block = Block::from_state_id(broken_state_id);
            crate::entity::mob::piglin_ai::PiglinAi::on_guarded_block_broken(
                self,
                actual_broken_block,
                cause,
            );
        }

        Some(broken_state_id)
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
        let change = self.write_block_state_if(position, replacement, flags, |id| {
            id == expected && self.matches_block_entity_owner(position, id, heart)
        })?;
        // A death or drop listener can place a new heart, even with the same state.
        if let Some(entity) = change.outgoing_entity.as_deref() {
            on_removed(entity);
        }
        Some((
            self.on_block_state_set(position, change, replacement, flags),
            replacement,
        ))
    }

    fn replace_broken_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        drops: bool,
        player_break: bool,
        params: &loot::LootContextParameters,
    ) -> Option<(BlockStateId, BlockStateId)> {
        let block = Block::from_state_id(expected);
        let owner = params.block_entity();
        // Level.destroyBlock rolls against the live block. Player mining rolls after removal.
        let rolled = (drops && !player_break)
            .then(|| crate::block::roll_loot(self, block, position, params));
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let change = self.write_block_state_if(position, replacement, flags, |state| {
            state == expected && self.matches_block_entity_owner(position, state, owner.as_ref())
        })?;
        // Infested blocks must publish removal before drop listeners can replace the air.
        let effects_first = player_break || block.id.host_by_infested().is_some();
        let drop_loot = || {
            if drops {
                let items = rolled
                    .unwrap_or_else(|| crate::block::roll_loot(self, block, position, params));
                crate::block::drop_rolled_loot(self, block, position, true, params, items);
            }
        };
        let notify = drops && flags.contains(BlockFlags::NOTIFY_LISTENERS);
        let previous = if effects_first {
            let previous = self.on_block_state_set(position, change, replacement, flags);
            drop_loot();
            previous
        } else {
            if notify {
                self.queue_current_block(position);
            }
            drop_loot();
            self.on_block_state_set(position, change, replacement, flags)
        };
        if notify {
            self.queue_current_block(position);
        }
        Some((previous, replacement))
    }

    fn fire_block_break_event(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        state: BlockStateId,
        cause: Option<&Arc<Player>>,
        owner: Option<&dyn BlockEntity>,
        flags: &mut BlockFlags,
    ) -> Option<u32> {
        if flags.contains(BlockFlags::SKIP_DROPS)
            && cause.is_some_and(|p| p.gamemode.load() == pumpkin_util::GameMode::Creative)
            && owner.is_some_and(BlockEntity::drops_for_creative_player)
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
            || cause.is_some_and(|player| !Arc::ptr_eq(&player.world(), self))
        {
            return None;
        }
        if event.drop {
            flags.remove(BlockFlags::SKIP_DROPS);
        } else {
            flags.insert(BlockFlags::SKIP_DROPS);
        }
        Some(event.exp)
    }

    fn destroy_particles_event(block: &Block) -> WorldEvent {
        if block == &Block::STRAW_BED {
            WorldEvent::ParticlesDestroyBlock
        } else {
            WorldEvent::ParticlesAndSoundDestroyBlock
        }
    }

    fn broadcast_destroy_block_particles(
        &self,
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
        if !items.is_empty()
            && let Some(block_entity) = params.block_entity()
        {
            for stack in &mut items {
                if Block::from_item_id(stack.item.id) == Some(block) {
                    block_entity.collect_item_components(stack);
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
            broken_block: Some(loot::BrokenBlock {
                position: *position,
                entity: self.get_existing_block_entity(position),
            }),
            block_state: Some(broken_block_state),
            position: Some(position.to_f64()),
            ..Default::default()
        };
        flags.insert(BlockFlags::SKIP_DROPS);
        let Some((broken_state_id, new_state_id)) = self.replace_broken_block_state(
            position,
            broken_block_state.id,
            flags,
            claims_drops,
            false,
            &params,
        ) else {
            return false;
        };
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

    #[must_use]
    pub const fn environment_attributes(&self) -> EnvironmentAttributes<'_> {
        EnvironmentAttributes::new(self)
    }

    #[must_use]
    pub fn get_sky_darken(&self) -> i32 {
        let sky_light_level = self.environment_attributes().get_dimension_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplaySkyLightLevel,
        );
        (15.0 - sky_light_level).clamp(0.0, 15.0) as i32
    }

    #[must_use]
    pub fn is_bright_outside(&self) -> bool {
        !self.dimension.has_fixed_time && self.get_sky_darken() < 4
    }

    #[must_use]
    pub fn is_dark_outside(&self) -> bool {
        !self.dimension.has_fixed_time && !self.is_bright_outside()
    }

    /// Checks if daylight burns undead monsters (`EnvironmentAttributes.MONSTERS_BURN`).
    #[must_use]
    pub fn monsters_burn(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayMonstersBurn,
            pos,
        )
    }

    /// Checks if water evaporates here (`EnvironmentAttributes.WATER_EVAPORATES`).
    #[must_use]
    pub fn water_evaporates(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayWaterEvaporates,
            pos,
        )
    }

    /// Checks if bees should stay inside beehives/nests (`EnvironmentAttributes.BEES_STAY_IN_HIVE`).
    #[must_use]
    pub fn bees_stay_in_hive(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayBeesStayInHive,
            pos,
        )
    }

    /// Checks if a creaking heart is active (`EnvironmentAttributes.CREAKING_ACTIVE`).
    #[must_use]
    pub fn creaking_active(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayCreakingActive,
            pos,
        )
    }

    /// Checks if an eyeblossom flower should be open (`EnvironmentAttributes.EYEBLOSSOM_OPEN`).
    #[must_use]
    pub fn eyeblossom_open(&self, pos: &BlockPos) -> Option<bool> {
        self.environment_attributes().get_value_tri_state(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayEyeblossomOpen,
            pos,
        )
    }

    #[must_use]
    pub fn get_effective_sky_brightness(&self, pos: &BlockPos) -> i32 {
        self.effective_sky_brightness_from(self.get_sky_light_level(pos))
    }

    fn effective_sky_brightness_from(&self, sky_light: u8) -> i32 {
        i32::from(sky_light) - self.get_sky_darken()
    }

    #[must_use]
    pub fn get_sun_angle(&self, pos: &BlockPos) -> f32 {
        let sun_angle_deg = self.environment_attributes().get_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::VisualSunAngle,
            pos,
        );
        sun_angle_deg * (std::f32::consts::PI / 180.0)
    }

    #[must_use]
    pub fn get_moon_phase(&self) -> MoonPhase {
        self.environment_attributes()
            .get_dimension_value_moon_phase()
    }

    #[must_use]
    pub fn get_moon_brightness(&self, pos: &BlockPos) -> f32 {
        let moon_phase = self.environment_attributes().get_value_moon_phase(pos);
        MOON_BRIGHTNESS_PER_PHASE[usize::from(moon_phase.index())]
    }

    #[must_use]
    pub fn can_pillager_patrol_spawn(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayCanPillagerPatrolSpawn,
            pos,
        )
    }

    #[must_use]
    pub fn surface_slime_spawn_chance(&self, pos: &BlockPos) -> f32 {
        self.environment_attributes().get_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplaySurfaceSlimeSpawnChance,
            pos,
        )
    }

    #[must_use]
    pub fn villager_activity(&self, pos: &BlockPos, baby: bool) -> Activity {
        self.environment_attributes().get_value_activity(baby, pos)
    }

    pub fn get_raw_brightness(&self, pos: &BlockPos, sky_darken: u8) -> u8 {
        let sky_light = self.get_sky_light_level(pos).saturating_sub(sky_darken);
        let block_light = self.get_block_light_level(pos).unwrap_or(0);
        sky_light.max(block_light)
    }

    pub fn get_max_local_raw_brightness(&self, pos: &BlockPos) -> u8 {
        self.get_raw_brightness(pos, self.get_sky_darken() as u8)
    }

    /// local brightness through the dimension curve.
    #[must_use]
    pub fn get_light_level_dependent_magic_value(&self, pos: &BlockPos) -> f32 {
        self.light_level_dependent_magic_value_with_sky(pos, self.get_sky_light_level(pos))
    }

    #[must_use]
    pub fn get_pathfinding_cost_from_light_levels(&self, pos: &BlockPos) -> f32 {
        self.get_light_level_dependent_magic_value(pos) - 0.5
    }

    /// [`Self::get_light_level_dependent_magic_value`] for a sky light the caller already read.
    #[must_use]
    pub fn light_level_dependent_magic_value_with_sky(&self, pos: &BlockPos, sky_light: u8) -> f32 {
        let sky_light = sky_light.saturating_sub(self.get_sky_darken() as u8);
        let block_light = self.get_block_light_level(pos).unwrap_or(0);
        brightness::light_level_curve(sky_light.max(block_light), self.dimension.ambient_light)
    }

    pub fn get_block_light_level(&self, position: &BlockPos) -> Option<u8> {
        self.level
            .light_engine
            .get_block_light_level(&self.level, position)
    }

    pub fn get_sky_light_level(&self, position: &BlockPos) -> u8 {
        self.level
            .light_engine
            .get_sky_light_level(&self.level, position)
    }

    #[must_use]
    pub fn can_see_sky(&self, position: &BlockPos) -> bool {
        self.is_within_build_height(position)
            && self.get_sky_light_level(position) >= MAX_LIGHT_LEVEL
    }

    /// [`Self::can_see_sky`] for a sky light the caller already read.
    #[must_use]
    pub const fn can_see_sky_with_light(&self, position: &BlockPos, sky_light: u8) -> bool {
        self.is_within_build_height(position) && sky_light >= MAX_LIGHT_LEVEL
    }

    const fn is_within_build_height(&self, position: &BlockPos) -> bool {
        position.0.y >= self.dimension.min_y
            && position.0.y < self.dimension.min_y + self.dimension.height
    }

    pub fn set_block_light_level(&self, position: &BlockPos, light_level: u8) {
        let _ = self
            .level
            .light_engine
            .set_block_light_level(&self.level, position, light_level);
    }

    pub fn set_sky_light_level(&self, position: &BlockPos, light_level: u8) {
        let _ = self
            .level
            .light_engine
            .set_sky_light_level(&self.level, position, light_level);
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
        self.pending_block_ticks_this_tick
            .contains(&(*block_pos, block.id))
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

    pub(crate) fn fire_item_spawn_event(&self, entity: &Entity, stack: &ItemStack) -> bool {
        let mut item_event = crate::plugin::api::events::entity::item_spawn::ItemSpawnEvent::new(
            entity.entity_id,
            entity.pos.load(),
            stack.item.registry_key.to_string(),
        );
        if let Some(server) = self.server.upgrade() {
            item_event = server.plugin_manager.fire_blocking(&server, item_event);
        }
        !item_event.cancelled
    }

    pub fn drop_stack(self: &Arc<Self>, pos: &BlockPos, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }

        let half_height = f64::from(EntityType::ITEM.dimension[1]) / 2.0;
        // TODO: vanilla `popResource` rolls from `level.random`; not seed-reproducible.
        let spawn_pos = {
            let mut r = rand::rng();
            Vector3::new(
                f64::from(pos.0.x) + 0.5 + r.random_range(-0.25..0.25),
                f64::from(pos.0.y) + 0.5 + r.random_range(-0.25..0.25) - half_height,
                f64::from(pos.0.z) + 0.5 + r.random_range(-0.25..0.25),
            )
        };
        self.spawn_item_at(spawn_pos, stack);
    }

    /// Spawns `stack` as an item entity at exactly `spawn_pos`, unless a plugin cancels it.
    pub fn spawn_item_at(self: &Arc<Self>, spawn_pos: Vector3<f64>, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }
        let entity = Entity::new(self.clone(), spawn_pos, &EntityType::ITEM);
        if !self.fire_item_spawn_event(&entity, &stack) {
            return;
        }

        let item_entity = Arc::new(ItemEntity::new(entity, stack));
        self.spawn_entity(item_entity);
    }

    pub fn drop_stack_from_face(
        self: &Arc<Self>,
        pos: &BlockPos,
        face: BlockDirection,
        stack: ItemStack,
    ) {
        if stack.is_empty() {
            return;
        }

        let offset = face.to_offset();
        let step_x = offset.x;
        let step_y = offset.y;
        let step_z = offset.z;

        let half_width = f64::from(EntityType::ITEM.dimension[0]) / 2.0;
        let half_height = f64::from(EntityType::ITEM.dimension[1]) / 2.0;

        let (spawn_pos, velocity) = {
            let mut r = rand::rng();
            let x = f64::from(pos.0.x)
                + 0.5
                + if step_x == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_x) * (0.5 + half_width)
                };
            let y = f64::from(pos.0.y)
                + 0.5
                + if step_y == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_y) * (0.5 + half_height)
                }
                - half_height;
            let z = f64::from(pos.0.z)
                + 0.5
                + if step_z == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_z) * (0.5 + half_width)
                };

            let delta_x = if step_x == 0 {
                r.random_range(-0.1..0.1)
            } else {
                f64::from(step_x) * 0.1
            };
            let delta_y = if step_y == 0 {
                r.random_range(0.0..0.1)
            } else {
                f64::from(step_y) * 0.1 + 0.1
            };
            let delta_z = if step_z == 0 {
                r.random_range(-0.1..0.1)
            } else {
                f64::from(step_z) * 0.1
            };

            (
                Vector3::new(x, y, z),
                Vector3::new(delta_x, delta_y, delta_z),
            )
        };

        let entity = Entity::new(self.clone(), spawn_pos, &EntityType::ITEM);
        if !self.fire_item_spawn_event(&entity, &stack) {
            return;
        }

        let item_entity = Arc::new(ItemEntity::new_with_velocity(entity, stack, velocity, 10));
        self.spawn_entity(item_entity);
    }

    pub fn strike_lightning(self: &Arc<Self>, pos: Vector3<f64>, effect_only: bool) {
        use pumpkin_data::entity::EntityType;
        use uuid::Uuid;
        let server_ref = self.server.upgrade();
        if let Some(server_ref) = server_ref {
            let mut event =
                crate::plugin::api::events::world::lightning_strike::LightningStrikeEvent::new(
                    pos,
                    effect_only,
                );
            event = server_ref.plugin_manager.fire_blocking(&server_ref, event);
            if event.cancelled {
                return;
            }
        }

        let lightning = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos,
            self,
            Uuid::new_v4(),
        );

        if let Some(bolt) = lightning
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            bolt.set_visual_only(effect_only);
        }

        self.spawn_entity(lightning);
    }

    /* ItemScatterer.java */
    pub fn scatter_inventory(
        self: &Arc<Self>,
        position: &BlockPos,
        inventory: &Arc<dyn Inventory>,
    ) {
        for i in 0..inventory.size() {
            self.scatter_stack(
                f64::from(position.0.x),
                f64::from(position.0.y),
                f64::from(position.0.z),
                inventory.remove_stack(i),
            );
        }
    }
    pub fn scatter_stack(self: &Arc<Self>, x: f64, y: f64, z: f64, mut stack: ItemStack) {
        const TRIANGULAR_DEVIATION: f64 = 0.114_850_001_711_398_36;

        const XZ_MODE: f64 = 0.0;
        const Y_MODE: f64 = 0.2;

        let width = f64::from(EntityType::ITEM.dimension[0]);
        let half_width = width / 2.0;
        let spawn_area = 1.0 - width;

        let mut rng = Xoroshiro::from_seed(get_seed());

        // TODO: Use world random here: world.random.nextDouble()
        let x = rng.next_f64().mul_add(spawn_area, x.floor()) + half_width;
        let y = rng.next_f64().mul_add(spawn_area, y.floor());
        let z = rng.next_f64().mul_add(spawn_area, z.floor()) + half_width;

        while !stack.is_empty() {
            let item = stack.split((rng.next_bounded_i32(21) + 10) as u8);
            let velocity = Vector3::new(
                rng.next_triangular(XZ_MODE, TRIANGULAR_DEVIATION),
                rng.next_triangular(Y_MODE, TRIANGULAR_DEVIATION),
                rng.next_triangular(XZ_MODE, TRIANGULAR_DEVIATION),
            );

            let entity = Entity::new(self.clone(), Vector3::new(x, y, z), &EntityType::ITEM);
            let entity = Arc::new(ItemEntity::new_with_velocity(entity, item, velocity, 10));
            self.spawn_entity(entity);
        }
    }
    /* End ItemScatterer.java */

    pub fn sync_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        self.sync_world_event_from(None, world_event, position, data);
    }

    /// Like [`Self::sync_world_event`], but skips `source`, whose client already played it.
    pub fn sync_world_event_from(
        &self,
        source: Option<&Player>,
        world_event: WorldEvent,
        position: BlockPos,
        data: i32,
    ) {
        let packet = CWorldEvent::new(world_event as i32, position, data, false);
        let origin = position.0.to_f64();
        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            source.is_none_or(|source| source.entity_id() != p.entity_id())
                && p.get_entity().pos.load().squared_distance_to_vec(&origin)
                    < WORLD_EVENT_RANGE * WORLD_EVENT_RANGE
        });
        Self::broadcast_java_players(&packet, recipients);
    }

    /// Sends a world event every player hears when `global_sound_events` is on, and a
    /// normal world event otherwise.
    pub fn sync_global_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        if !self.level_info.load().game_rules.global_sound_events {
            self.sync_world_event(world_event, position, data);
            return;
        }
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let center = position.to_centered_f64();
        for player in server.get_all_players() {
            let player_pos = player.get_entity().pos.load();
            // Far players get it 32 blocks away in its direction, other dimensions on themselves.
            let sound_pos = if !std::ptr::eq(player.world().as_ref(), self) {
                player_pos
            } else if player_pos.squared_distance_to_vec(&center) < GLOBAL_EVENT_DISTANCE.powi(2) {
                center
            } else {
                player_pos + (center - player_pos).normalize() * GLOBAL_EVENT_DISTANCE
            };
            let packet = CWorldEvent::new(
                world_event as i32,
                BlockPos::floored_v(sound_pos),
                data,
                true,
            );
            Self::broadcast_java_players(&packet, std::iter::once(&player));
        }
    }

    pub fn set_block_destroy_stage(&self, entity_id: i32, location: BlockPos, stage: i8) {
        let chunk_pos = location.chunk_position();
        let packet = CSetBlockDestroyStage::new(entity_id.into(), location, stage);
        self.broadcast_to_chunk(chunk_pos, &packet);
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
            .0
            .iter()
            .filter_map(|name| pumpkin_data::structures::StructureKeys::from_name(name))
            .collect();
        self.level
            .world_gen
            .load()
            .has_structure_piece_at(pos, &wanted)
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
        if state.is_empty {
            0.0
        } else if fluid.matches_type(self.get_fluid(&position.up())) {
            1.0
        } else {
            state.height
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

    /// Updates neighboring blocks of a block with a specified source block
    pub fn update_neighbors_at(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        source_block: &Block,
        except: Option<BlockDirection>,
    ) {
        neighbor_updater::update_neighbors_at(self, block_pos, source_block, except);
    }

    /// Updates neighboring blocks of a block
    pub fn update_neighbors(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        except: Option<BlockDirection>,
    ) {
        let source_block = self.get_block(block_pos);
        self.update_neighbors_at(block_pos, source_block, except);
    }

    pub fn update_neighbor(self: &Arc<Self>, neighbor_block_pos: &BlockPos, source_block: &Block) {
        neighbor_updater::update_neighbor(self, neighbor_block_pos, source_block);
    }

    fn execute_neighbor_update(
        self: &Arc<Self>,
        position: &BlockPos,
        source_position: &BlockPos,
        source_block: &Block,
        include_fluid: bool,
        restored: Option<&Arc<dyn BlockEntity>>,
    ) {
        let (block, fluid) = if include_fluid {
            let (block, fluid) = self.get_block_and_fluid(position);
            (block, Some(fluid))
        } else {
            (self.get_block(position), None)
        };

        let mut event = crate::plugin::api::events::block::block_physics::BlockPhysicsEvent::new(
            self.clone(),
            *position,
            *source_position,
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled || restored.is_some_and(|owner| !self.is_registered_block_entity(owner))
        {
            return;
        }

        if let Some(pumpkin_block) = self.block_registry.get_pumpkin_block(block.id) {
            pumpkin_block.on_neighbor_update(OnNeighborUpdateArgs {
                world: self,
                block,
                position,
                source_block,
                notify: false,
            });
        }

        if let Some(fluid) = fluid
            && let Some(pumpkin_fluid) = self.block_registry.get_pumpkin_fluid(fluid.id)
        {
            pumpkin_fluid.on_neighbor_update(self, fluid, position, false);
        }
    }

    pub fn update_neighbour_for_output_signal(
        self: &Arc<Self>,
        pos: &BlockPos,
        changed_block: &Block,
    ) {
        self.for_each_comparator(pos, |target| self.update_neighbor(target, changed_block));
    }

    fn for_each_comparator(&self, pos: &BlockPos, mut notify: impl FnMut(&BlockPos)) {
        for direction in BlockDirection::horizontal() {
            let mut relative_pos = pos.offset(direction.to_offset());
            if self.is_loaded(&relative_pos) {
                let state = self.get_block_state(&relative_pos);
                if state.id.to_block() == &Block::COMPARATOR {
                    notify(&relative_pos);
                } else if state.is_solid_block() {
                    relative_pos = relative_pos.offset(direction.to_offset());
                    if self.is_loaded(&relative_pos) {
                        let second_state = self.get_block_state(&relative_pos);
                        if second_state.id.to_block() == &Block::COMPARATOR {
                            notify(&relative_pos);
                        }
                    }
                }
            }
        }
    }

    fn connected_chest(&self, position: &BlockPos, state: BlockStateId) -> Option<BlockPos> {
        if !matches!(
            block_entity_type_name(state),
            Some("chest" | "trapped_chest")
        ) {
            return None;
        }
        crate::block::blocks::chests::connected_half(
            self,
            state.to_block(),
            position,
            pumpkin_data::block_properties::ChestLikeProperties::from_state_id(state),
        )
    }

    fn for_each_input_comparator(
        &self,
        position: &BlockPos,
        state: BlockStateId,
        notify: impl Fn(&BlockPos),
    ) {
        self.for_each_comparator(position, &notify);
        // Both halves expose the combined inventory to comparators.
        if let Some(other) = self.connected_chest(position, state) {
            self.for_each_comparator(&other, notify);
        }
    }

    /// Sends output-signal updates for block entities changed this tick, in list order.
    fn flush_comparator_updates(self: &Arc<Self>, block_entities: &[Arc<dyn BlockEntity>]) {
        for be in block_entities {
            // Vanilla `BlockEntity.setChanged` -> `Level.updateNeighbourForOutputSignal`.
            if !be.is_comparator_dirty() {
                continue;
            }
            be.clear_comparator_dirty();
            let pos = be.get_position();
            // The list is a snapshot, so the chunk may be gone by now.
            if let Some(state_id) = self.get_block_state_id_if_loaded(&pos) {
                self.update_neighbour_for_output_signal(&pos, state_id.to_block());
            }
        }
    }

    /// Mirrors vanilla `BlockEntity.setChanged` -> `LevelChunk.markUnsaved`, keeping
    /// `pending_block_entities` and `chunk.dirty` current for modified block entities.
    fn flush_dirty_block_entities(&self, block_entities: &[Arc<dyn BlockEntity>]) {
        let mut dirty_by_chunk: FxHashMap<Vector2<i32>, Vec<&Arc<dyn BlockEntity>>> =
            FxHashMap::default();
        for be in block_entities {
            if be.is_dirty() {
                dirty_by_chunk
                    .entry(be.get_position().chunk_position())
                    .or_default()
                    .push(be);
            }
        }
        for (chunk_pos, dirty_entities) in dirty_by_chunk {
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                self.write_block_entities_to_chunk(chunk, &dirty_entities);
            });
        }
    }

    pub fn update_from_neighbor_shapes(
        self: &Arc<Self>,
        state_id: BlockStateId,
        pos: &BlockPos,
    ) -> BlockStateId {
        let mut current_state_id = state_id;
        for direction in BlockDirection::all() {
            let block = Block::from_state_id(current_state_id);
            let neighbor_pos = pos.offset(direction.to_offset());
            let neighbor_state_id = self.get_block_state_id(&neighbor_pos);
            current_state_id = self.block_registry.get_state_for_neighbor_update(
                self,
                block,
                current_state_id,
                pos,
                direction,
                &neighbor_pos,
                neighbor_state_id,
            );
        }
        current_state_id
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
        self.load_nbt_into_block_entity(&self.get_block_entity(&pos)?, tag)
    }

    fn load_nbt_into_block_entity(
        self: &Arc<Self>,
        existing: &Arc<dyn BlockEntity>,
        tag: &NbtCompound,
    ) -> Option<bool> {
        let pos = existing.get_position();
        let mut before = NbtCompound::new();
        existing.write_nbt(&mut before);

        let mut load_nbt = tag.clone();
        load_nbt.put_string("id", existing.resource_location().to_string());
        load_nbt.put_int("x", pos.0.x);
        load_nbt.put_int("y", pos.0.y);
        load_nbt.put_int("z", pos.0.z);
        let reloaded = crate::block::entities::block_entity_from_nbt(&load_nbt)?;

        let mut after = NbtCompound::new();
        reloaded.write_nbt(&mut after);
        let changed = before != after;

        reloaded.set_world(Arc::downgrade(self));
        if !self.replace_block_entity(existing, reloaded.clone()) {
            return None;
        }
        if !self.is_registered_block_entity(&reloaded) {
            return Some(changed);
        }

        reloaded.on_nbt_loaded(self, Some(existing.as_ref()));
        let current_state_id = self.get_block_state_id(&pos);
        self.send_block_updated(&pos, current_state_id, current_state_id);
        if current_state_id.has_analog_output_signal() {
            self.notify_restored_comparators(&reloaded);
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

        let Some(placement) = self.place_block_state_if(pos, state_id, flags, |_| true) else {
            return false;
        };
        let changed = placement
            .entity
            .zip(input.nbt.as_ref())
            .and_then(|(owner, tag)| self.load_nbt_into_block_entity(&owner, tag));
        placement.previous != state_id || changed == Some(true)
    }

    pub fn replace_with_state_for_neighbor_update(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        direction: BlockDirection,
        flags: BlockFlags,
    ) {
        neighbor_updater::update_shape(self, block_pos, direction, flags);
    }

    fn execute_shape_update(
        self: &Arc<Self>,
        block_pos: &BlockPos,
        direction: BlockDirection,
        neighbor_pos: &BlockPos,
        neighbor_state_id: BlockStateId,
        flags: BlockFlags,
    ) {
        let (block, block_state_id) = self.get_block_and_state_id(block_pos);

        if flags.contains(BlockFlags::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT)
            && *block == Block::REDSTONE_WIRE
        {
            return;
        }

        let new_state_id = self.block_registry.get_state_for_neighbor_update(
            self,
            block,
            block_state_id,
            block_pos,
            direction,
            neighbor_pos,
            neighbor_state_id,
        );

        if new_state_id != block_state_id {
            if is_air(new_state_id) {
                let mut break_flags = flags | BlockFlags::NOTIFY_ALL;
                if let Some(server) = self.server.upgrade() {
                    let event = server.plugin_manager.fire_blocking(
                        &server,
                        crate::plugin::api::events::block::block_destroy::BlockDestroyEvent::new(
                            self.clone(),
                            block,
                            *block_pos,
                            !break_flags.contains(BlockFlags::SKIP_DROPS),
                        ),
                    );
                    if event.cancelled {
                        return;
                    }
                    if event.should_drop {
                        break_flags.remove(BlockFlags::SKIP_DROPS);
                    } else {
                        break_flags.insert(BlockFlags::SKIP_DROPS);
                    }
                }
                self.break_block_if_state(block_pos, block_state_id, break_flags, None);
            } else {
                self.set_block_state(block_pos, new_state_id, flags);
            }
        }
    }

    pub fn is_spawning_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs && level_data.game_rules.spawn_monsters
    }

    /// Returns whether monsters can be spawned in the world
    pub fn should_spawn_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs
            && level_data.game_rules.spawn_monsters
            && level_data.difficulty != Difficulty::Peaceful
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

    pub fn get_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        match self.get_block_entity_if_chunk_loaded(block_pos) {
            BlockEntityLookup::Unloaded => None,
            BlockEntityLookup::Loaded(entity) => entity,
        }
    }

    /// Distinguishes an unavailable chunk from a loaded position without a block entity.
    pub(crate) fn get_block_entity_if_chunk_loaded(
        &self,
        block_pos: &BlockPos,
    ) -> BlockEntityLookup {
        let mut rebuilt_chest = None;
        let result = self.lookup_block_entity(
            block_pos,
            BlockEntityMode::Immediate {
                rebuilt_chest: &mut rebuilt_chest,
            },
        );
        // A loaded half need not be ticking, so invalidate the pair after releasing the chunk locks.
        if let Some(state) = rebuilt_chest
            && self.connected_chest(block_pos, state).is_some()
        {
            self.refresh_input_comparators(block_pos);
            // Reading a comparator can unpack loot and dispatch synchronous plugin callbacks.
            if let BlockEntityLookup::Loaded(Some(entity)) = &result
                && !self.is_registered_block_entity(entity)
            {
                return BlockEntityLookup::Loaded(
                    self.get_existing_block_entity(block_pos).filter(|current| {
                        current.resource_location() == entity.resource_location()
                    }),
                );
            }
        }
        result
    }

    // The menu must finish the player's loot roll before refreshing a rebuilt pair.
    pub(crate) fn chest_for_menu(
        &self,
        pos: &BlockPos,
        rebuilt: &mut Option<BlockStateId>,
    ) -> Option<Arc<dyn BlockEntity>> {
        match self.lookup_block_entity(
            pos,
            BlockEntityMode::Immediate {
                rebuilt_chest: rebuilt,
            },
        ) {
            BlockEntityLookup::Loaded(entity) => entity,
            BlockEntityLookup::Unloaded => None,
        }
    }

    /// Gets the live or saved entity without creating a default for a missing record.
    pub fn get_existing_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        match self.lookup_block_entity(block_pos, BlockEntityMode::Existing) {
            BlockEntityLookup::Unloaded => None,
            BlockEntityLookup::Loaded(entity) => entity,
        }
    }

    fn lookup_block_entity(
        &self,
        block_pos: &BlockPos,
        mode: BlockEntityMode<'_>,
    ) -> BlockEntityLookup {
        if !self.is_in_build_limit(*block_pos) {
            return BlockEntityLookup::Loaded(None);
        }
        let chunk_pos = block_pos.chunk_position();
        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                self.get_block_entity_in_chunk(chunk, block_pos, mode)
            })
            .map_or(BlockEntityLookup::Unloaded, BlockEntityLookup::Loaded)
    }

    fn get_block_entity_in_chunk(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
        mode: BlockEntityMode<'_>,
    ) -> Option<Arc<dyn BlockEntity>> {
        let relative = block_pos.chunk_relative_position();
        chunk
            .section
            .read_block_absolute_y(
                relative.x as usize,
                relative.y,
                relative.z as usize,
                |state| {
                    if matches!(mode, BlockEntityMode::Activate { .. })
                        && block_entity_type_name(state).is_none()
                    {
                        self.detach_block_entity(chunk, block_pos);
                        return None;
                    }
                    self.resolve_block_entity(chunk, block_pos, state, mode)
                },
            )
            .flatten()
    }

    fn resolve_block_entity(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
        block_state: BlockStateId,
        mode: BlockEntityMode<'_>,
    ) -> Option<Arc<dyn BlockEntity>> {
        let expected_name = block_entity_type_name(block_state)?;
        let from_template = matches!(
            mode,
            BlockEntityMode::Activate {
                from_template: true,
                ..
            }
        );
        let create_if_missing = !matches!(mode, BlockEntityMode::Existing);
        let matches_state = |entity: &Arc<dyn BlockEntity>| {
            block_entity_path(entity.resource_location()) == Some(expected_name)
        };
        let chunk_pos = block_pos.chunk_position();
        if let Some(entity) = self.get_live_block_entity(block_pos)
            && matches_state(&entity)
        {
            return Some(entity);
        }

        let mut pending = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entries = self.block_entities.entry(chunk_pos);
        if let Entry::Occupied(entries) = &mut entries
            && let Some(entity) = entries.get().get(block_pos)
        {
            if matches_state(entity) {
                return Some(entity.clone());
            }
            if !matches!(mode, BlockEntityMode::Activate { .. }) {
                return None;
            }
            entries.get_mut().remove(block_pos);
            self.custom_block_entity_data.remove(block_pos);
            chunk.mark_dirty(true);
        }
        let promoted = pending.get(block_pos).and_then(|nbt| {
            let entity = block_entity_from_nbt(nbt)?;
            (entity.get_position() == *block_pos && matches_state(&entity)).then_some((entity, nbt))
        });
        let entity = match promoted {
            Some((entity, nbt)) => {
                if let Some(custom_data) = nbt
                    .get_compound("PumpkinCustomData")
                    .or_else(|| nbt.get_compound("BukkitValues"))
                {
                    self.custom_block_entity_data
                        .insert(*block_pos, custom_data.clone());
                }
                entity
            }
            // An invalid saved heart must not adopt a protector before activation repairs it.
            None if expected_name == "creaking_heart"
                && matches!(mode, BlockEntityMode::Immediate { .. })
                && pending.contains_key(block_pos) =>
            {
                return None;
            }
            None if create_if_missing => {
                if matches!(mode, BlockEntityMode::Activate { .. })
                    && pending.remove(block_pos).is_some()
                {
                    chunk.mark_dirty(true);
                }
                if expected_name == "bed" {
                    Arc::new(crate::block::entities::bed::BedBlockEntity::new(*block_pos))
                        as Arc<dyn BlockEntity>
                } else {
                    let entity = crate::block::entities::create_block_entity_for_state(
                        block_state,
                        *block_pos,
                    )?;
                    if let BlockEntityMode::Immediate { rebuilt_chest }
                    | BlockEntityMode::Activate { rebuilt_chest, .. } = mode
                        && matches!(expected_name, "chest" | "trapped_chest")
                    {
                        *rebuilt_chest = Some(block_state);
                    }
                    pending.insert(*block_pos, block_entity_nbt(entity.as_ref()));
                    chunk.mark_dirty(true);
                    entity
                }
            }
            _ => return None,
        };
        if let Some(weak) = self.weak_self() {
            entity.set_world(weak);
        }
        entries.or_default().insert(*block_pos, entity.clone());
        if MovingBlocks::is_moving_block(entity.as_ref()) {
            if from_template {
                self.moving_blocks.track(*block_pos);
            } else {
                self.moving_blocks.track_restored(*block_pos);
            }
        }
        Some(entity)
    }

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

    fn bedrock_block_entity_data(
        &self,
        state_id: BlockStateId,
        position: BlockPos,
    ) -> Option<NbtCompound> {
        self.get_existing_block_entity(&position)?
            .bedrock_block_actor_data(state_id)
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

    pub fn add_block_entity(&self, entity: Arc<dyn BlockEntity>) {
        self.register_block_entity(entity, BlockEntityRegistration::Add);
    }

    pub(crate) fn add_block_entity_if_vacant(&self, entity: Arc<dyn BlockEntity>) {
        let position = entity.get_position();
        if !self.register_block_entity(entity, BlockEntityRegistration::Vacant) {
            tracing::debug!(?position, "Skipped stale moving piston installation");
        }
    }

    /// Installs reconstructed data if the original entity still owns the loaded block position.
    pub fn replace_block_entity(
        &self,
        previous: &Arc<dyn BlockEntity>,
        entity: Arc<dyn BlockEntity>,
    ) -> bool {
        self.register_block_entity(entity, BlockEntityRegistration::Replace(previous))
    }

    /// Restores an entity reconstructed from `nbt` while the position has the expected owner.
    /// Installs the raw pending record before updating clients and comparators.
    /// Returns `false` if the position is unavailable, the block is incompatible, or the owner differs before installation.
    #[must_use]
    pub fn restore_block_entity(
        self: &Arc<Self>,
        previous: Option<&Arc<dyn BlockEntity>>,
        entity: &Arc<dyn BlockEntity>,
        nbt: &NbtCompound,
    ) -> bool {
        let position = entity.get_position();
        if !self.is_in_build_limit(position)
            || !self.register_block_entity(
                entity.clone(),
                BlockEntityRegistration::Restore { previous, nbt },
            )
        {
            return false;
        }
        self.notify_restored_comparators(entity);
        true
    }

    fn notify_restored_comparators(self: &Arc<Self>, entity: &Arc<dyn BlockEntity>) {
        let position = entity.get_position();
        if self.is_registered_block_entity(entity) {
            let state = self.get_block_state_id(&position);
            self.for_each_input_comparator(&position, state, |target| {
                neighbor_updater::update_restored_comparator(
                    self,
                    target,
                    state.to_block(),
                    entity,
                );
            });
        }
    }

    fn register_block_entity(
        &self,
        entity: Arc<dyn BlockEntity>,
        registration: BlockEntityRegistration<'_>,
    ) -> bool {
        let position = entity.get_position();
        let chunk_pos = position.chunk_position();
        let relative = position.chunk_relative_position();
        let source = match registration {
            BlockEntityRegistration::Restore { nbt, .. } => Some(nbt),
            _ => None,
        };
        let mut nbt = source
            .cloned()
            .unwrap_or_else(|| block_entity_nbt(entity.as_ref()));
        if let Some(weak) = self.weak_self() {
            entity.set_world(weak);
        }
        let registered_entity = entity.clone();
        let installed = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk.section.read_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                    |state| {
                        if !block_entity_type_name(state).is_some_and(|name| {
                            Some(name) == block_entity_path(entity.resource_location())
                        }) {
                            return false;
                        }
                        let mut pending = chunk
                            .pending_block_entities
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let entries = self.block_entities.entry(chunk_pos);
                        let current = match &entries {
                            Entry::Occupied(entries) => entries.get().get(&position),
                            Entry::Vacant(_) => None,
                        };
                        let matches_owner = match registration {
                            BlockEntityRegistration::Add => true,
                            BlockEntityRegistration::Replace(previous)
                            | BlockEntityRegistration::Restore {
                                previous: Some(previous),
                                ..
                            } => current.is_some_and(|live| Arc::ptr_eq(live, previous)),
                            BlockEntityRegistration::Vacant
                            | BlockEntityRegistration::Restore { previous: None, .. } => {
                                current.is_none()
                            }
                        };
                        if !matches_owner {
                            return false;
                        }
                        if let Some(source) = source {
                            nbt.child_tags.remove("BukkitValues");
                            nbt.child_tags.remove("PumpkinCustomData");
                            nbt.put_string("id", entity.resource_location().to_string());
                            nbt.put_int("x", position.0.x);
                            nbt.put_int("y", position.0.y);
                            nbt.put_int("z", position.0.z);
                            if let Some(custom_data) = source
                                .get_compound("PumpkinCustomData")
                                .or_else(|| source.get_compound("BukkitValues"))
                            {
                                self.custom_block_entity_data
                                    .insert(position, custom_data.clone());
                            } else {
                                self.custom_block_entity_data.remove(&position);
                            }
                        }
                        // Keep a caller's raw restore record even for a Bedrock-only actor.
                        if state.to_block().has_block_entity() || source.is_some() {
                            if let Some(custom_data) = self.custom_block_entity_data.get(&position)
                            {
                                nbt.put_compound("PumpkinCustomData", custom_data.clone());
                            }
                            pending.insert(position, nbt);
                        }
                        entries.or_default().insert(position, entity);
                        if MovingBlocks::is_moving_block(registered_entity.as_ref()) {
                            self.moving_blocks.track(position);
                        }
                        chunk.mark_dirty(true);
                        true
                    },
                )
            })
            .flatten()
            .unwrap_or(false);
        if installed {
            if matches!(
                registration,
                BlockEntityRegistration::Restore {
                    previous: Some(_),
                    ..
                }
            ) && self.is_registered_block_entity(&registered_entity)
            {
                self.close_container_screens_at(&position);
            }
            self.broadcast_block_entity(&registered_entity);
        }
        installed
    }

    pub fn add_block_entity_nbt(&self, block_pos: BlockPos, nbt: &NbtCompound) {
        let chunk_pos = block_pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.insert(block_pos, nbt.clone());
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            chunk.mark_dirty(true);
            self.pending_block_entity_migrations.push(chunk_pos);
        });
    }

    fn detach_block_entity(&self, chunk: &ChunkData, position: &BlockPos) -> bool {
        let chunk_pos = position.chunk_position();
        let mut pending = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut entities = self.block_entities.entry(chunk_pos).or_default();
        let removed_live = entities.remove(position).is_some();
        let removed_pending = pending.remove(position).is_some();
        if removed_live || removed_pending {
            self.custom_block_entity_data.remove(position);
            chunk.mark_dirty(true);
        }
        drop(entities);
        self.moving_blocks.untrack(position);
        drop(pending);
        self.block_entities
            .remove_if(&chunk_pos, |_, entities| entities.is_empty());
        removed_live || removed_pending
    }

    fn refresh_rebuilt_chest(&self, position: &BlockPos) {
        if let Some(state) = self.get_block_state_id_if_loaded(position)
            && self.connected_chest(position, state).is_some()
        {
            self.refresh_input_comparators(position);
        }
    }

    pub(crate) fn refresh_input_comparators(&self, position: &BlockPos) {
        if let Some(input) = self.get_block_state_id_if_loaded(position)
            && input.has_analog_output_signal()
        {
            self.for_each_input_comparator(position, input, |target| {
                self.refresh_comparator(target);
            });
        }
    }

    fn refresh_comparator(&self, target: &BlockPos) {
        use crate::block::blocks::redstone::{
            abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
        };
        let state = self.get_block_state(target);
        if state.id.to_block() == &Block::COMPARATOR {
            ComparatorBlock.update_powered(self, *target, state, &Block::COMPARATOR);
        }
    }

    pub fn remove_block_entity(&self, position: &BlockPos) {
        let chunk_pos = position.chunk_position();
        if let Some(removed) = self.level.read_chunk_sync(&chunk_pos, |chunk| {
            self.detach_block_entity(chunk, position)
        }) {
            // Invalidate the signal independently of any interrupted restore callback.
            if removed {
                self.refresh_input_comparators(position);
            }
        } else {
            self.block_entities.remove_if_mut(&chunk_pos, |_, entries| {
                if entries.remove(position).is_some() {
                    self.custom_block_entity_data.remove(position);
                }
                entries.is_empty()
            });
            self.moving_blocks.untrack(position);
        }
    }

    fn index_test_instance_pois(&self, chunk_pos: Vector2<i32>) {
        let mut positions = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter_map(|(pos, nbt)| {
                        (pos.chunk_position() == chunk_pos
                            && nbt.get_string("id").and_then(block_entity_path)
                                == Some("test_instance_block"))
                        .then_some(*pos)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        positions.retain(|pos| {
            self.get_block_state_id_if_loaded(pos)
                .is_some_and(|id| id.to_block_id() == Block::TEST_INSTANCE_BLOCK.id)
        });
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

    fn migrate_pending_block_entities(&self, chunk_pos: Vector2<i32>) {
        let mut detached = Vec::new();
        let Some(migrated) = self.level.read_chunk_sync(&chunk_pos, |chunk| {
            let is_valid_position =
                |pos| chunk.contains_block_position(pos) && self.is_in_build_limit(pos);
            let pending: Vec<_> = {
                let mut records = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let count = records.len();
                records.retain(|position, _| is_valid_position(*position));
                if records.len() != count {
                    chunk.mark_dirty(true);
                }
                records.keys().copied().collect()
            };
            let legacy = chunk.legacy_block_entity_positions();
            let checked_legacy = legacy.is_some();
            let mut migrated = Vec::new();
            for pos in pending.into_iter().chain(legacy.into_iter().flatten()) {
                if !is_valid_position(pos) {
                    continue;
                }
                let mut rebuilt_chest = None;
                let previous = self.get_live_block_entity(&pos);
                let current = self.get_block_entity_in_chunk(
                    chunk,
                    &pos,
                    BlockEntityMode::Activate {
                        from_template: false,
                        rebuilt_chest: &mut rebuilt_chest,
                    },
                );
                if let Some(old) = previous {
                    if current.as_ref().is_some_and(|new| Arc::ptr_eq(new, &old)) {
                        continue;
                    }
                    detached.push(pos);
                }
                if let Some(entity) = current {
                    migrated.push((entity, rebuilt_chest.is_some()));
                }
            }
            if checked_legacy {
                chunk.finish_block_entity_recovery();
            }
            migrated
        }) else {
            return;
        };
        for pos in detached {
            self.close_container_screens_at(&pos);
        }
        // Promotion preserves the persisted record and its custom data.
        for (entity, rebuilt_chest) in migrated {
            if rebuilt_chest && self.is_registered_block_entity(&entity) {
                self.refresh_rebuilt_chest(&entity.get_position());
            }
            self.broadcast_block_entity(&entity);
        }
    }

    pub(crate) fn matches_block_entity_owner(
        &self,
        position: &BlockPos,
        state: BlockStateId,
        expected: Option<&Arc<dyn BlockEntity>>,
    ) -> bool {
        expected.map_or_else(
            || {
                self.get_live_block_entity(position).is_none_or(|current| {
                    block_entity_path(current.resource_location()) != block_entity_type_name(state)
                })
            },
            |entity| self.is_registered_block_entity(entity),
        )
    }

    pub(crate) fn is_registered_block_entity(&self, entity: &Arc<dyn BlockEntity>) -> bool {
        self.get_live_block_entity(&entity.get_position())
            .is_some_and(|current| Arc::ptr_eq(&current, entity))
    }

    pub(crate) fn broadcast_block_entity(&self, entity: &Arc<dyn BlockEntity>) {
        if !self.is_registered_block_entity(entity) {
            return;
        }
        let position = entity.get_position();
        let chunk = position.chunk_position();
        if let Some(nbt) = entity.chunk_data_nbt() {
            let bytes = pumpkin_nbt::Nbt::from(nbt).write_unnamed();
            self.broadcast_to_chunk(
                chunk,
                &CBlockEntityData::new(
                    position,
                    VarInt(entity.get_id() as i32),
                    bytes.as_ref().into(),
                ),
            );
        }
        let state = self.get_block_state_id(&position);
        if let Some(data) = bedrock_chest_block_actor(state, position)
            .or_else(|| entity.bedrock_block_actor_data(state))
        {
            self.broadcast_to_chunk_bedrock(chunk, &CBlockActorData::new(position, data));
        }
    }

    pub(crate) fn sync_block_entity(&self, entity: &Arc<dyn BlockEntity>) {
        self.level
            .read_chunk_sync(&entity.get_position().chunk_position(), |chunk| {
                self.write_block_entities_to_chunk(chunk, std::slice::from_ref(entity));
            });
    }

    pub fn update_block_entity(&self, entity: &Arc<dyn BlockEntity>) {
        self.sync_block_entity(entity);
        self.broadcast_block_entity(entity);
    }

    pub fn spawn_structure_entity(
        self: &Arc<Self>,
        mut nbt: NbtCompound,
        biome: Option<&'static Biome>,
        finalize: bool,
    ) {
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
            self.spawn_entity(entity);
        }
    }

    #[must_use]
    pub fn intersects_aabb_with_hit(
        from: Vector3<f64>,
        to: Vector3<f64>,
        min: Vector3<f64>,
        max: Vector3<f64>,
    ) -> Option<(f64, BlockDirection, Vector3<f64>)> {
        let dir = to.sub(&from);
        let mut tmin: f64 = 0.0;
        let mut tmax: f64 = 1.0;

        let mut hit_axis = None;
        let mut hit_is_min = false;

        macro_rules! check_axis {
            ($axis:ident, $dir_axis:ident, $min_axis:ident, $max_axis:ident) => {{
                if dir.$dir_axis.abs() < 1e-8 {
                    if from.$dir_axis < min.$min_axis || from.$dir_axis > max.$max_axis {
                        return None;
                    }
                } else {
                    let inv_d = 1.0 / dir.$dir_axis;
                    let t_near = (min.$min_axis - from.$dir_axis) * inv_d;
                    let t_far = (max.$max_axis - from.$dir_axis) * inv_d;

                    let (t_entry, t_exit, is_min_face) = if inv_d >= 0.0 {
                        (t_near, t_far, true)
                    } else {
                        (t_far, t_near, false)
                    };

                    if t_entry > tmin {
                        tmin = t_entry;
                        hit_axis = Some(stringify!($axis));
                        hit_is_min = is_min_face;
                    }
                    tmax = tmax.min(t_exit);
                    if tmax < tmin {
                        return None;
                    }
                }
            }};
        }

        check_axis!(x, x, x, x);
        check_axis!(y, y, y, y);
        check_axis!(z, z, z, z);

        if tmax < 0.0 || tmin > 1.0 {
            return None;
        }

        let direction = match (hit_axis, hit_is_min) {
            (Some("x"), true) => BlockDirection::West,
            (Some("x"), false) => BlockDirection::East,
            (Some("y"), true) => BlockDirection::Down,
            (Some("y"), false) => BlockDirection::Up,
            (Some("z"), true) => BlockDirection::North,
            (Some("z"), false) => BlockDirection::South,
            _ => {
                if dir.y < 0.0 {
                    BlockDirection::Up
                } else if dir.y > 0.0 {
                    BlockDirection::Down
                } else {
                    BlockDirection::North
                }
            }
        };

        let t_hit = tmin.max(0.0);
        let hit_pos = from + dir * t_hit;
        Some((t_hit, direction, hit_pos))
    }

    /// Clips the segment against the outline shapes of `state`. A shapeless block,
    /// air above all, cannot be hit.
    fn clip_outline_shapes(
        state: &BlockState,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> Option<(BlockDirection, Vector3<f64>)> {
        let mut closest_hit: Option<(f64, BlockDirection, Vector3<f64>)> = None;

        for shape in state.get_block_outline_shapes_at(block_pos) {
            let world_min = shape.min.add(&block_pos.0.to_f64());
            let world_max = shape.max.add(&block_pos.0.to_f64());

            if let Some((t, dir, hit_pos)) =
                Self::intersects_aabb_with_hit(from, to, world_min, world_max)
                && closest_hit
                    .as_ref()
                    .is_none_or(|(closest_t, _, _)| t < *closest_t)
            {
                closest_hit = Some((t, dir, hit_pos));
            }
        }

        closest_hit.map(|(_, dir, hit_pos)| (dir, hit_pos))
    }

    pub fn ray_outline_check_detailed(
        &self,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> Option<(BlockDirection, Vector3<f64>)> {
        Self::clip_outline_shapes(self.get_block_state(block_pos), block_pos, from, to)
    }

    fn ray_outline_check(
        &self,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> (bool, Option<BlockDirection>) {
        if let Some((dir, _)) = self.ray_outline_check_detailed(block_pos, from, to) {
            (true, Some(dir))
        } else {
            let state = self.get_block_state(block_pos);
            if state.outline_shapes.is_empty() {
                (true, None)
            } else {
                (false, None)
            }
        }
    }

    /// Traces a ray through the world, testing blocks and fluids according to `context`.
    /// Vanilla: `BlockGetter.clip(ClipContext)`.
    pub fn clip(
        &self,
        context: &pumpkin_world::clip::ClipContext,
    ) -> pumpkin_world::clip::BlockHitResult {
        pumpkin_world::clip::clip(self, context)
    }

    /// Like [`Self::clip`], but a ray leaving the world border stops at it. The flag says whether
    /// the hit is the border rather than a block.
    pub fn clip_including_border(
        &self,
        context: &pumpkin_world::clip::ClipContext,
    ) -> (pumpkin_world::clip::BlockHitResult, bool) {
        let hit = self.clip(context);
        let Ok(border) = self.worldborder.lock() else {
            return (hit, false);
        };
        let from = context.from;
        if !border.is_within_bounds(from.x, from.z, 0.0)
            || border.is_within_bounds(hit.location.x, hit.location.z, 0.0)
        {
            return (hit, false);
        }
        let delta = hit.location - from;
        let location = border.clamp_to_bounds(hit.location);
        let border_hit = pumpkin_world::clip::BlockHitResult::hit(
            location,
            BlockDirection::get_nearest(delta.x, delta.y, delta.z),
            BlockPos::floored(location.x, location.y, location.z),
            false,
        );
        (border_hit, true)
    }

    pub fn ray_trace_block(
        &self,
        start_pos: Vector3<f64>,
        end_pos: Vector3<f64>,
        include_fluids: bool,
    ) -> Option<(BlockPos, BlockDirection, Vector3<f64>)> {
        let fluid = if include_fluids {
            pumpkin_world::clip::ClipFluid::Any
        } else {
            pumpkin_world::clip::ClipFluid::None
        };
        let hit = self.clip(&pumpkin_world::clip::ClipContext::new(
            start_pos,
            end_pos,
            pumpkin_world::clip::ClipBlock::Outline,
            fluid,
        ));
        if hit.is_miss {
            None
        } else {
            Some((hit.block_pos, hit.direction, hit.location))
        }
    }

    pub fn ray_trace_entities(
        &self,
        start: Vector3<f64>,
        end: Vector3<f64>,
    ) -> Vec<(Arc<dyn EntityBase>, Vector3<f64>, f64)> {
        if start == end {
            return Vec::new();
        }

        let min_x = start.x.min(end.x) - 1.0;
        let max_x = start.x.max(end.x) + 1.0;
        let min_y = start.y.min(end.y) - 1.0;
        let max_y = start.y.max(end.y) + 1.0;
        let min_z = start.z.min(end.z) - 1.0;
        let max_z = start.z.max(end.z) + 1.0;
        let ray_box = BoundingBox::new(
            Vector3::new(min_x, min_y, min_z),
            Vector3::new(max_x, max_y, max_z),
        );

        let mut hits = Vec::new();

        for entity in self.entity_index.query(self.entities.load_full(), ray_box) {
            let bb = entity.get_entity().bounding_box.load();
            if let Some((t, _, hit_pos)) =
                Self::intersects_aabb_with_hit(start, end, bb.min, bb.max)
            {
                let distance = (hit_pos - start).length();
                hits.push((entity, hit_pos, distance, t));
            }
        }

        for player in self
            .entity_index
            .query_players(self.players.load_full(), ray_box)
        {
            let bb = player.get_entity().bounding_box.load();
            if let Some((t, _, hit_pos)) =
                Self::intersects_aabb_with_hit(start, end, bb.min, bb.max)
            {
                let distance = (hit_pos - start).length();
                hits.push((player as Arc<dyn EntityBase>, hit_pos, distance, t));
            }
        }

        hits.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));
        hits.into_iter()
            .map(|(ent, hit_pos, dist, _)| (ent, hit_pos, dist))
            .collect()
    }

    /// Returns the closest entity the segment from `start` to `end` hits, or
    /// `None`. Convenience wrapper over [`Self::ray_trace_entities`].
    pub fn ray_trace_entity(
        &self,
        start: Vector3<f64>,
        end: Vector3<f64>,
    ) -> Option<(Arc<dyn EntityBase>, Vector3<f64>, f64)> {
        self.ray_trace_entities(start, end).into_iter().next()
    }

    /// Traces the block grid from `start_pos` to `end_pos` (vanilla
    /// `Block.clip` semantics) and returns the first block the ray actually
    /// passes through whose outline collides and whose `hit_check` returns
    /// true, together with the direction reported for that hit. The start
    /// block is tested like any other; since the ray begins inside it, the
    /// reported direction there is a fallback rather than a true entry face.
    /// Returns `None` when nothing is hit or the ray starts and ends in the
    /// same block.
    pub fn raycast(
        self: &Arc<Self>,
        start_pos: Vector3<f64>,
        end_pos: Vector3<f64>,
        hit_check: impl Fn(&BlockPos, &Arc<Self>) -> bool,
    ) -> Option<(BlockPos, BlockDirection)> {
        if start_pos == end_pos {
            return None;
        }

        let adjust = -1.0e-7f64;
        let to = end_pos.lerp(&start_pos, adjust);
        let from = start_pos.lerp(&end_pos, adjust);

        let mut block = BlockPos::floored(from.x, from.y, from.z);

        if hit_check(&block, self) {
            let (collision, direction) = self.ray_outline_check(&block, from, to);
            if let Some(dir) = direction
                && collision
            {
                return Some((block, dir));
            }
        }

        let difference = to.sub(&from);

        let step = difference.sign();

        let delta = Vector3::new(
            if step.x == 0 {
                f64::MAX
            } else {
                (f64::from(step.x)) / difference.x
            },
            if step.y == 0 {
                f64::MAX
            } else {
                (f64::from(step.y)) / difference.y
            },
            if step.z == 0 {
                f64::MAX
            } else {
                (f64::from(step.z)) / difference.z
            },
        );

        let mut next = Vector3::new(
            delta.x
                * (if step.x > 0 {
                    1.0 - (from.x - from.x.floor())
                } else {
                    from.x - from.x.floor()
                }),
            delta.y
                * (if step.y > 0 {
                    1.0 - (from.y - from.y.floor())
                } else {
                    from.y - from.y.floor()
                }),
            delta.z
                * (if step.z > 0 {
                    1.0 - (from.z - from.z.floor())
                } else {
                    from.z - from.z.floor()
                }),
        );

        while next.x <= 1.0 || next.y <= 1.0 || next.z <= 1.0 {
            let block_direction = match (next.x, next.y, next.z) {
                (x, y, z) if x < y && x < z => {
                    block.0.x += step.x;
                    next.x += delta.x;
                    if step.x > 0 {
                        BlockDirection::West
                    } else {
                        BlockDirection::East
                    }
                }
                (_, y, z) if y < z => {
                    block.0.y += step.y;
                    next.y += delta.y;
                    if step.y > 0 {
                        BlockDirection::Down
                    } else {
                        BlockDirection::Up
                    }
                }
                _ => {
                    block.0.z += step.z;
                    next.z += delta.z;
                    if step.z > 0 {
                        BlockDirection::North
                    } else {
                        BlockDirection::South
                    }
                }
            };

            if hit_check(&block, self) {
                let (collision, direction) = self.ray_outline_check(&block, from, to);
                if collision {
                    if let Some(dir) = direction {
                        return Some((block, dir));
                    }
                    return Some((block, block_direction));
                }
            }
        }

        None
    }

    /// Broadcasts a packet to all players who currently have the target chunk loaded.
    pub fn broadcast_to_chunk<P: ClientPacket>(&self, chunk_pos: Vector2<i32>, packet: &P) {
        let players = self.players.load();

        let recipients = players.iter().filter(|p| {
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        Self::broadcast_java_players(packet, recipients);
    }

    pub fn broadcast_to_chunk_bedrock<P: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        packet: &P,
    ) {
        let players = self.players.load();
        let recipients = players.iter().filter_map(|player| {
            if player
                .watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
            {
                return Some(client);
            }
            None
        });
        Self::broadcast_bedrock_grouped(packet, recipients);
    }

    pub fn broadcast_to_chunk_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        let recipients = players.iter().filter(|p| {
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        for p in recipients {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Broadcasts a packet to chunk watchers, excluding specific players.
    pub fn broadcast_to_chunk_except<P: ClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        packet: &P,
    ) {
        let players = self.players.load();

        let recipients = players.iter().filter(|p| {
            if except.contains(&p.get_entity().entity_uuid) {
                return false;
            }
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        Self::broadcast_java_players(packet, recipients);
    }

    pub fn broadcast_to_chunk_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            if except.contains(&p.get_entity().entity_uuid) {
                return false;
            }
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in recipients {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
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
        arena: &[Vector2<i32>],
    ) -> Result<(), String> {
        if !save_all_entities && arena.is_empty() {
            return Ok(());
        }
        let positions: FxHashSet<_> = arena.iter().copied().collect();
        let live_chunks = || -> FxHashSet<_> {
            if save_all_entities {
                self.level
                    .live_entity_chunk_positions()
                    .into_iter()
                    .collect()
            } else {
                positions
                    .iter()
                    .copied()
                    .filter(|pos| {
                        self.level
                            .get_entity_chunk_sync(pos)
                            .is_some_and(|chunk| chunk.is_live_for_save())
                    })
                    .collect()
            }
        };
        // Validate the live set around the registry read, before writing any records.
        // An entity can move across chunks, so retry the entire scope together.
        let mut live = live_chunks();
        let mut retried = false;
        let entities = loop {
            let entities = self.entities.load_full();
            let current = live_chunks();
            if current.is_subset(&live) {
                break entities;
            }
            // A full save may be the last one before storage closes. Only
            // periodic arena saves can defer the snapshot to a later tick.
            if retried && !save_all_entities {
                return Err("Entity chunks activated during both save attempts".into());
            }
            retried = true;
            live = current;
            tokio::task::yield_now().await;
        };

        if save_all_entities {
            self.save_entities_by_chunk(&entities, live, false).await;
        } else {
            let arena_entities: Vec<_> = entities
                .iter()
                .filter(|e| positions.contains(&e.get_entity().chunk_pos.load()))
                .cloned()
                .collect();
            self.save_entities_by_chunk(&arena_entities, live, false)
                .await;
        }
        Ok(())
    }

    async fn snapshot_dragon_fight(
        &self,
        save_all_entities: bool,
    ) -> Result<Option<NbtCompound>, String> {
        let Some(mutex) = &self.dragon_fight else {
            self.snapshot_entities(save_all_entities, &[]).await?;
            return Ok(None);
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
            self.snapshot_entities(save_all_entities, &arena).await?;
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
                return Ok(Some(data));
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
        let _save_guard = self.dimension_data_save_lock.lock().await;
        let raids_data = {
            let _raids_tick = self
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_save_data()
        };
        let snapshot = self.snapshot_dragon_fight(save_all_entities).await;
        let folder = self.level.level_folder.dim_folder.clone();
        tokio::task::spawn_blocking(move || {
            let raids = pumpkin_world::world_info::data_files::write_raids(&folder, &raids_data)
                .map_err(|err| format!("Failed to save raids: {err}"));
            if let Some(data) = snapshot? {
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

        if let Ok(mut portal_poi) = self.portal_poi.try_lock() {
            let _ = portal_poi.save_all();
        }

        {
            let custom_data = self
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !custom_data.is_empty() {
                let custom_data_path = self
                    .level
                    .level_folder
                    .root_folder
                    .join("pumpkin_custom_data.nbt");
                let nbt = pumpkin_nbt::Nbt::from(custom_data.clone());
                let _ = std::fs::write(custom_data_path, nbt.write());
            }
        }

        self.level
            .should_save
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.level.level_channel.notify();

        result?;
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

    pub fn populate_chunk(&self, chunk_pos: Vector2<i32>) {
        let populate_event =
            crate::plugin::api::events::world::chunk_populate::ChunkPopulateEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, populate_event);
        }
    }

    pub fn unload_chunk(&self, chunk_pos: Vector2<i32>) {
        let unload_event =
            crate::plugin::api::events::world::chunk_unload::ChunkUnloadEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
    }

    pub fn load_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let load_event = crate::plugin::api::events::world::entities_load::EntitiesLoadEvent::new(
            chunk_pos,
            entity_count,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, load_event);
        }
    }

    pub fn unload_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let unload_event =
            crate::plugin::api::events::world::entities_unload::EntitiesUnloadEvent::new(
                chunk_pos,
                entity_count,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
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

    pub fn skip_time(&self, skip_amount: i64) {
        let time_event =
            crate::plugin::api::events::world::time_skip::TimeSkipEvent::new(skip_amount);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, time_event);
        }
    }

    pub fn trigger_raid(&self, pos: BlockPos) {
        let raid_event = crate::plugin::api::events::raid::raid_trigger::RaidTriggerEvent::new(pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn spawn_raid_wave(&self, wave: u32, pos: BlockPos) {
        let wave_event =
            crate::plugin::api::events::raid::raid_spawn_wave::RaidSpawnWaveEvent::new(wave, pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, wave_event);
        }
    }

    pub fn finish_raid(&self, victory: bool) {
        let raid_event =
            crate::plugin::api::events::raid::raid_finish::RaidFinishEvent::new(victory);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn stop_raid(&self, reason: String) {
        let raid_event = crate::plugin::api::events::raid::raid_stop::RaidStopEvent::new(reason);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn async_structure_generate(
        &self,
        world_name: String,
        structure_name: String,
        pos: BlockPos,
    ) {
        let event = crate::plugin::api::events::world::async_structure_generate::AsyncStructureGenerateEvent::new(
            world_name,
            structure_name,
            pos,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    pub fn async_structure_spawn(&self, world_name: String, structure_name: String, pos: BlockPos) {
        let event =
            crate::plugin::api::events::world::async_structure_spawn::AsyncStructureSpawnEvent::new(
                world_name,
                structure_name,
                pos,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }
}

impl BlockAccessor for World {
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
    world: &World,
    spawn_state: &SpawnState,
    spawn_mobs: bool,
    spawn_enemies: bool,
) -> Vec<&'static MobCategory> {
    let spawn_passives = spawn_persistent(world) && spawn_mobs;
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

    fn spawn_mobs_for_chunk_generation(
        &self,
        cache: &mut dyn GenerationCache,
        biome: &'static Biome,
        chunk_x: i32,
        chunk_z: i32,
    ) {
        natural_spawner::spawn_mobs_for_chunk_generation(&self.0, cache, biome, chunk_x, chunk_z);
    }

    fn spawn_structure_entities(&self, entities: Vec<(NbtCompound, &'static Biome, bool)>) {
        for (nbt, biome, finalize) in entities {
            self.0.spawn_structure_entity(nbt, Some(biome), finalize);
        }
    }
}

struct CubicCurve {
    a: f32,
    b: f32,
    c: f32,
}

impl CubicCurve {
    fn new(v1: f32, v2: f32) -> Self {
        Self {
            a: 3.0 * v1 - 3.0 * v2 + 1.0,
            b: -6.0 * v1 + 3.0 * v2,
            c: 3.0 * v1,
        }
    }

    fn sample(&self, t: f32) -> f32 {
        ((self.a * t + self.b) * t + self.c) * t
    }

    fn sample_gradient(&self, t: f32) -> f32 {
        (3.0 * self.a * t + 2.0 * self.b) * t + self.c
    }
}

/// Calculates the celestial (sun) angle fraction in `[0.0, 1.0]`.
/// Matches vanilla 26.2 `EnvironmentAttributes.SUN_ANGLE` easing with `symmetricCubicBezier(0.362, 0.241)`.
#[must_use]
pub fn calculate_celestial_angle(time_of_day: i64) -> f32 {
    let ticks = time_of_day.rem_euclid(24000);
    let alpha = if ticks < 6000 {
        (ticks + 18000) as f32 / 24000.0
    } else {
        (ticks - 6000) as f32 / 24000.0
    };

    let x_curve = CubicCurve::new(0.362, 0.638);
    let y_curve = CubicCurve::new(0.241, 0.759);

    let mut t = alpha;
    let mut solved = false;
    for _ in 0..4 {
        let error = x_curve.sample(t) - alpha;
        if error.abs() < 1e-5 {
            solved = true;
            break;
        }
        let gradient = x_curve.sample_gradient(t);
        if gradient < 1e-5 {
            break;
        }
        t -= (error / gradient).clamp(-0.25, 0.25);
    }

    if !solved {
        let mut t0 = 0.0f32;
        let mut t1 = 1.0f32;
        for _ in 0..64 {
            if t0 >= t1 {
                break;
            }
            let error = x_curve.sample(t) - alpha;
            if error.abs() < 1e-5 {
                break;
            }
            if error < 0.0 {
                t0 = t;
            } else {
                t1 = t;
            }
            t = f32::midpoint(t1, t0);
        }
    }

    y_curve.sample(t)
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

fn should_changed_state_keep_block_entity(old: BlockStateId, new: BlockStateId) -> bool {
    use pumpkin_data::tag::{Block as BlockTag, Taggable};

    [
        &BlockTag::MINECRAFT_COPPER_CHESTS,
        &BlockTag::MINECRAFT_COPPER_GOLEM_STATUES,
    ]
    .into_iter()
    .any(|tag| old.to_block().has_tag(tag) && new.to_block().has_tag(tag))
}

fn block_entity_nbt(block_entity: &dyn BlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    block_entity.write_internal(&mut nbt);
    nbt
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{
        Block,
        block_properties::{
            BedPart, ChestLikeProperties, ChestType, HorizontalFacing,
            WhiteBedLikeProperties as BedProperties,
        },
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::{
        chunk::{ChunkData, format::anvil::SingleChunkDataSerializer, io::Dirtiable},
        world::BlockFlags,
    };
    use uuid::Uuid;

    use super::{
        NaturalSpawnChunkCache, bedrock_block_breaking_rate, bedrock_chest_block_actor,
        merge_entity_records, natural_spawn_chunk_count, spawn_list_for_tick,
    };

    use crate::{
        plugin::{
            BoxFuture, EventRwHandler,
            api::events::entity::entity_spawn::EntitySpawnEvent,
            block::{block_drop_item::BlockDropItemEvent, block_physics::BlockPhysicsEvent},
            player::{
                inventory_close::InventoryCloseEvent, inventory_interact::InventoryClickEvent,
            },
            server::packet::PacketSentEvent,
        },
        server::Server,
    };
    use pumpkin_data::{packet::clientbound::play::SOUND, sound::Sound};
    use pumpkin_protocol::ser::NetworkReadExt;
    use std::sync::{Arc, Mutex};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn java_login_skips_a_departed_player_from_its_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::World;
        use crate::entity::ai::test_support;
        use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
        use pumpkin_protocol::{
            java::{
                client::play::{CKeepAlive, CPlayerInfoUpdate, CRemovePlayerInfo},
                packet_decoder::TCPNetworkDecoder,
            },
            packet::MultiVersionJavaPacket,
        };

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (departing, _departing_peer) =
            test_support::java_sound_recipient(&server, &world, "Departing")?;
        let (remaining, _remaining_peer) =
            test_support::java_sound_recipient(&server, &world, "Remaining")?;
        let (joining, peer) = test_support::java_sound_recipient(&server, &world, "Joining")?;
        let client = joining.client.java().ok_or("missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

        let snapshot = [departing.clone(), remaining.clone()];
        assert!(world.remove_player(&departing, true).await.is_some());
        World::enqueue_java_player_list_snapshot(&server, client, &snapshot, false);
        let marker = 1234;
        assert!(client.try_send_packet(&CKeepAlive::new(marker)));
        let packets = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            marker,
        )
        .await?;

        let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
        let add_id = CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION);
        let mut list_packets = packets
            .iter()
            .filter(|packet| packet.id == remove_id || packet.id == add_id);
        let removal = list_packets.next().ok_or("missing removal")?;
        assert_eq!(removal.id, remove_id);
        let mut removal = removal.payload.as_ref();
        assert_eq!(removal.get_var_int()?.0, 1);
        assert_eq!(removal.get_uuid()?, departing.gameprofile.id);
        let addition = list_packets.next().ok_or("missing login snapshot")?;
        assert_eq!(addition.id, add_id);
        let mut addition = addition.payload.as_ref();
        let _flags = addition.get_u8()?;
        assert_eq!(addition.get_var_int()?.0, 1);
        assert_eq!(addition.get_uuid()?, remaining.gameprofile.id);
        assert!(list_packets.next().is_none());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tab_list_cleanup_keeps_a_reconnected_players_entry()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
        use pumpkin_protocol::{
            java::{
                client::play::{CKeepAlive, CRemovePlayerInfo},
                packet_decoder::TCPNetworkDecoder,
            },
            packet::MultiVersionJavaPacket,
        };
        use pumpkin_util::{GameMode, math::vector3::Vector3};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        let java = viewer.client.java().ok_or("missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

        let spawn_player = || {
            server.spawn_simulated_player_with_persistence(
                &world,
                "Reconnect",
                Vector3::new(0.0, 64.0, 0.0),
                GameMode::Survival,
                true,
            )
        };
        let previous = spawn_player().await?;
        assert!(
            world
                .remove_player(previous.player(), false)
                .await
                .is_some()
        );
        let successor = spawn_player().await?;
        assert_eq!(
            previous.player().gameprofile.id,
            successor.player().gameprofile.id
        );
        world.broadcast_player_list_removal(previous.player());

        let marker = 2468;
        assert!(java.try_send_packet(&CKeepAlive::new(marker)));
        let packets = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            marker,
        )
        .await?;
        let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
        assert!(!packets.iter().any(|packet| packet.id == remove_id));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_login_skips_a_departed_player_from_its_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{CPlayerList, World};
        use crate::{
            entity::{ai::test_support, player::Player},
            net::{
                ClientPlatform, GameProfile, PlayerConfig,
                bedrock::nethernet::{test_client, test_packets},
            },
        };
        use pumpkin_data::dimension::Dimension;
        use pumpkin_protocol::{codec::var_uint::VarUInt, packet::Packet, serial::PacketRead};
        use pumpkin_util::GameMode;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        for name in ["Departing", "Joining"] {
            let client = test_client(&server).await?;
            let player = Arc::new(Player::new(
                Arc::new(ClientPlatform::Bedrock(client.clone())),
                GameProfile {
                    id: Uuid::new_v4(),
                    name: name.into(),
                    properties: arc_swap::ArcSwap::default(),
                    profile_actions: None,
                },
                PlayerConfig::default(),
                &world,
                GameMode::Survival,
            ));
            assert!(server.admit_player(&world, &player));
            players.push((client, player));
        }
        let [(_, departing), (client, _)] = players.as_slice() else {
            return Err("expected two Bedrock players".into());
        };
        server.initialize_scoreboard(departing);

        let id = departing.gameprofile.id;
        let list_actions = |packets: Vec<bytes::Bytes>| {
            packets
                .into_iter()
                .filter_map(|packet| {
                    let mut payload = packet.as_ref();
                    if VarUInt::read(&mut payload).ok()?.0 as i32 != CPlayerList::PACKET_ID {
                        return None;
                    }
                    let _count = VarUInt::read(&mut payload).ok()?;
                    let (action, entry) = CPlayerList::read_entry_key(&mut payload)?;
                    (entry == id).then_some(action)
                })
                .collect::<Vec<_>>()
        };

        let snapshot = departing.bedrock_player_list();
        World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
        assert_eq!(
            list_actions(test_packets(client).await),
            [CPlayerList::ACTION_ADD]
        );

        departing.set_tab_list_listed(false);
        World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
        let hidden = departing.bedrock_tab_list_update();
        assert_eq!(
            list_actions(test_packets(client).await),
            [CPlayerList::ACTION_REMOVE]
        );
        departing.set_tab_list_listed(true);
        World::enqueue_bedrock_player_list_entry(&server, client, departing, &hidden);
        assert_eq!(
            list_actions(test_packets(client).await),
            [CPlayerList::ACTION_ADD]
        );

        assert!(world.remove_player(departing, true).await.is_some());
        World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
        assert_eq!(
            list_actions(test_packets(client).await),
            [CPlayerList::ACTION_REMOVE]
        );
        Ok(())
    }

    #[derive(Default)]
    struct TogglePitches(Mutex<Vec<u32>>);

    impl EventRwHandler<PacketSentEvent> for TogglePitches {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                let mut payload = event.payload.as_ref();
                if event.packet_id == SOUND.0
                    && let Ok(id) = payload.get_var_int()
                    && [
                        Sound::BlockWoodenDoorOpen,
                        Sound::BlockWoodenTrapdoorOpen,
                        Sound::BlockFenceGateOpen,
                    ]
                    .iter()
                    .any(|sound| id.0 == i32::from(*sound as u16) + 1)
                    && payload.get_var_int().is_ok()
                    // Three i32 position fields and one f32 volume precede the pitch.
                    && let Some(pitch) = payload.get(16..20)
                    && let Ok(bytes) = <[u8; 4]>::try_from(pitch)
                {
                    self.0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(u32::from_be_bytes(bytes));
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wind_burst_block_toggles_draw_from_the_world_random()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{BlockFlags, BlockInteraction, Explosion, LegacyRand, RandomImpl};
        use crate::{
            entity::{EntityBase, ai::test_support},
            plugin::EventPriority,
        };
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, mut peer) =
            test_support::java_sound_recipient(&server, &world, "WindSoundTest")?;
        player
            .get_entity()
            .set_pos(pumpkin_util::math::vector3::Vector3::new(8.5, 64.0, 8.5));
        let pitches = Arc::new(TogglePitches::default());
        server
            .plugin_manager
            .register_blocking(pitches.clone(), EventPriority::Normal, None);
        let mut expected = LegacyRand::from_seed(19);
        *world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = LegacyRand::from_seed(19);
        let next_draw = || {
            world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .next_f32()
                .to_bits()
        };
        let position = BlockPos::new(0, 64, 0);
        world.level.loaded_chunks.insert(
            position.chunk_position(),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let trigger = Explosion::new(
            3.0,
            position.to_centered_f64(),
            BlockInteraction::TriggerBlock,
        );
        let keep = Explosion::new(3.0, position.to_centered_f64(), BlockInteraction::Keep);

        for block in [
            &Block::OAK_DOOR,
            &Block::OAK_TRAPDOOR,
            &Block::OAK_FENCE_GATE,
        ] {
            let initial = block.default_state.id;
            world.set_block_state(&position, initial, BlockFlags::empty());
            world
                .block_registry
                .explode(block, &world, &position, &keep);
            assert_eq!(world.get_block_state_id(&position), initial);
            assert_eq!(next_draw(), expected.next_f32().to_bits());

            world
                .block_registry
                .explode(block, &world, &position, &trigger);
            assert_ne!(world.get_block_state_id(&position), initial);
            test_support::wait_for_java_packets(&player, &mut peer).await?;
            let pitch = expected.next_f32() * 0.1 + 0.9;
            assert_eq!(
                std::mem::take(
                    &mut *pitches
                        .0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                ),
                [pitch.to_bits()],
            );
            assert_eq!(next_draw(), expected.next_f32().to_bits());
        }
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    fn force_test_chunk(world: &super::World) {
        let chunk = Vector2::new(0, 0);
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chunk);
    }

    #[tokio::test]
    async fn breeze_wind_charge_bursts_only_above_the_flight_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, r#type::from_type};
        use pumpkin_data::{dimension::Dimension, entity::EntityType};
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let limit = Vector3::new(8.5, f64::from(world.get_top_y() + 30), 8.5);
        let spawn = || {
            from_type(
                &EntityType::BREEZE_WIND_CHARGE,
                limit,
                &world,
                Uuid::new_v4(),
            )
        };
        let unloaded = spawn();
        unloaded.tick(unloaded.as_ref(), &server);
        assert!(unloaded.get_entity().is_removed());

        force_test_chunk(&world);
        let charge = spawn();
        charge
            .get_entity()
            .set_velocity(Vector3::new(0.0, 1.0, 0.0));
        charge.tick(charge.as_ref(), &server);
        assert!(!charge.get_entity().is_removed());

        // A second move would put the cow outside the burst radius.
        charge
            .get_entity()
            .set_velocity(Vector3::new(0.0, 8.0, 0.0));
        let target = from_type(
            &EntityType::COW,
            limit.add_raw(2.0, 1.0, 0.0),
            &world,
            Uuid::new_v4(),
        );
        world.add_entity_silent(target.clone());
        charge.tick(charge.as_ref(), &server);
        assert!(charge.get_entity().is_removed());
        assert!(target.get_entity().velocity.load().x > 0.0);
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn mounted_wither_ticks_in_peaceful_only_if_its_vehicle_goes_first()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, ai::test_support, boss::wither::WitherEntity, r#type::from_type,
        };
        use pumpkin_data::{dimension::Dimension, entity::EntityType};
        use pumpkin_util::{Difficulty, math::vector3::Vector3};
        use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        force_test_chunk(&world);
        let position = Vector3::new(8.5, 194.0, 8.5);

        for vehicle_first in [true, false] {
            world.set_difficulty(Difficulty::Normal);
            let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
            let wither =
                WitherEntity::new(Entity::new(world.clone(), position, &EntityType::WITHER));
            wither.set_invulnerable_ticks(1);
            let passenger: Arc<dyn EntityBase> = wither.clone();
            let entrants = if vehicle_first {
                [&boat, &passenger]
            } else {
                [&passenger, &boat]
            };
            for entrant in entrants {
                assert!(world.spawn_entity(entrant.clone()));
            }
            assert!(
                boat.get_entity()
                    .add_passenger_forced(boat.clone(), passenger)
            );

            world.set_difficulty(Difficulty::Peaceful);
            server.tick();

            let base = wither.get_entity();
            assert_eq!(
                wither.get_invulnerable_ticks(),
                i32::from(!vehicle_first),
                "the Wither should finish charging only when its vehicle ticks first"
            );
            assert_eq!(
                base.tick_count.load(Relaxed),
                if vehicle_first { 2 } else { 1 }
            );
            assert!(world.get_entity_by_id(base.entity_id).is_none());
            world.remove_entity(boat.as_ref());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn passenger_of_a_player_ticks_once_with_or_without_a_root_vehicle()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
        use pumpkin_data::{dimension::Dimension, entity::EntityType};
        use pumpkin_util::math::vector3::Vector3;
        use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        force_test_chunk(&world);
        let position = Vector3::new(8.5, 194.0, 8.5);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Notch")?;
        player.get_entity().set_pos(position);
        let player_vehicle: Arc<dyn EntityBase> = player.clone();
        let passenger = from_type(&EntityType::MARKER, position, &world, Uuid::new_v4());
        assert!(world.spawn_entity(passenger.clone()));
        assert!(
            player
                .get_entity()
                .add_passenger(player_vehicle.clone(), passenger.clone())
        );

        server.tick();
        assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 1);

        let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
        assert!(world.spawn_entity(boat.clone()));
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), player_vehicle)
        );
        server.tick();
        assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 2);

        server.shutdown().await;
        Ok(())
    }

    fn record(uuid: Option<Uuid>, id: &str) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", id.to_string());
        if let Some(uuid) = uuid {
            nbt.put_uuid("UUID", uuid);
        }
        nbt
    }

    fn ids(data: &[NbtCompound]) -> Vec<&str> {
        data.iter()
            .filter_map(|record| record.get_string("id"))
            .collect()
    }

    fn block_record(id: &str, pos: BlockPos) -> NbtCompound {
        let mut nbt = record(None, id);
        nbt.put_int("x", pos.0.x);
        nbt.put_int("y", pos.0.y);
        nbt.put_int("z", pos.0.z);
        nbt
    }

    fn load_test_chunk(world: &super::World, position: BlockPos) -> Arc<ChunkData> {
        let pos = position.chunk_position();
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        world.level.loaded_chunks.insert(pos, chunk.clone());
        chunk
    }

    fn pending_record(chunk: &ChunkData, position: BlockPos) -> Option<NbtCompound> {
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&position)
            .cloned()
    }

    #[tokio::test]
    async fn block_loot_does_not_copy_a_replacement_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::loot::{BrokenBlock, LootContextParameters};
        use pumpkin_data::{data_component_impl::ContainerImpl, item::Item, item_stack::ItemStack};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let params = LootContextParameters {
            world: Some(&world),
            position: Some(pos.to_f64()),
            broken_block: Some(BrokenBlock {
                position: pos,
                entity: None,
            }),
            ..Default::default()
        };
        // A neighbor callback installed a shulker before the old block rolled its loot.
        world.set_block_state(
            &pos,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let inventory = world
            .get_block_entity(&pos)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing shulker")?;
        inventory.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        let drops = crate::block::collect_loot(&world, &Block::DIRT, &pos, &params);
        let dirt = drops.first().ok_or("missing dirt drop")?;
        assert!(dirt.get_data_component::<ContainerImpl>().is_none());
        assert!(super::loot::evaluate_predicate_value(
            &serde_json::json!({
                "type": "location_check",
                "predicate": { "block": { "blocks": "minecraft:shulker_box", "nbt": {} } }
            }),
            &params,
        ));
        let drops = crate::block::collect_loot(
            &world,
            &Block::SHULKER_BOX,
            &pos,
            &LootContextParameters::default(),
        );
        let stack = drops.first().ok_or("missing shulker drop")?;
        let contents = stack
            .get_data_component::<ContainerImpl>()
            .ok_or("missing inventory")?;
        let [(slot, item)] = contents.items.as_slice() else {
            return Err("expected one occupied shulker slot".into());
        };
        assert_eq!(
            (*slot, item.get_item(), item.item_count),
            (0, &Item::DIAMOND, 3)
        );
        let pot = pos.east();
        let mut props = pumpkin_data::block_properties::DecoratedPotLikeProperties::default(
            &Block::DECORATED_POT,
        );
        props.cracked = true;
        let cracked = props.to_state_id(&Block::DECORATED_POT);
        world.set_block_state(&pot, cracked, BlockFlags::NOTIFY_ALL);
        let entity = world.get_live_block_entity(&pot).ok_or("missing pot")?;
        let pot_entity = entity
            .as_any()
            .downcast_ref::<crate::block::entities::decorated_pot::DecoratedPotBlockEntity>()
            .unwrap();
        pot_entity.decorations.lock().unwrap().front =
            Some(ItemStack::new(1, &Item::FLOW_POTTERY_SHERD));
        for position in [None, Some(pos.to_f64())] {
            let context = LootContextParameters {
                position,
                block_state: Some(cracked.to_state()),
                ..Default::default()
            };
            let sherds = crate::block::collect_loot(&world, &Block::DECORATED_POT, &pot, &context);
            assert_eq!(
                sherds.first().map(ItemStack::get_item),
                Some(&Item::FLOW_POTTERY_SHERD)
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replacement_workstation_does_not_inherit_tickets()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::dimension::Dimension;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let station = Block::BARREL.default_state.id;
        let flags = BlockFlags::UPDATE_KNOWN_SHAPE;
        let claim = || world.portal_poi.lock().unwrap().acquire_ticket(&pos);
        world.set_block_state(&pos, station, flags);
        assert!(claim());
        let mut open = pumpkin_data::block_properties::BarrelLikeProperties::from_state_id(station);
        open.open = true;
        world.set_block_state(&pos, open.to_state_id(&Block::BARREL), flags);
        assert!(!claim());
        // Pause the removal before its callbacks, then let a second writer replace the barrel.
        let air = Block::AIR.default_state.id;
        let change = world
            .write_block_state_if(&pos, air, flags, |_| true)
            .unwrap();
        // Inject the stale claim seen when placement wins the index lock before removal.
        world
            .portal_poi
            .lock()
            .unwrap()
            .add_poi(pos, pumpkin_data::poi_type::PoiType::Fisherman);
        assert!(claim());
        world.set_block_state(&pos, station, flags);
        assert!(claim(), "replacement inherited an exhausted ticket");
        world.on_block_state_set(&pos, change, air, flags);
        assert_eq!(
            world.portal_poi.lock().unwrap().get_type(&pos),
            Some(pumpkin_data::poi_type::PoiType::Fisherman)
        );
        assert!(!claim());
        // A signal reader saw the barrel before a concurrent removal.
        let state = world.get_block_state(&pos);
        world.remove_block_entity(&pos);
        assert!(
            crate::block::container_comparator_output(&crate::block::GetComparatorOutputArgs {
                world: &world,
                block: &Block::BARREL,
                state,
                position: &pos,
                direction: pumpkin_data::BlockDirection::West,
            })
            .is_none()
        );
        assert!(world.get_live_block_entity(&pos).is_none());
        server.shutdown().await;
        Ok(())
    }

    struct PlaceStoneOnDrop {
        clear: bool,
    }

    impl EventRwHandler<BlockDropItemEvent> for PlaceStoneOnDrop {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockDropItemEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(
                    event
                        .world
                        .portal_poi
                        .lock()
                        .unwrap()
                        .get_type(&event.block_pos),
                    None
                );
                assert_eq!(
                    event
                        .world
                        .unsent_block_changes
                        .lock()
                        .unwrap()
                        .get(&event.block_pos),
                    Some(&Block::AIR.default_state.id)
                );
                event.world.set_block_state(
                    &event.block_pos,
                    Block::STONE.default_state.id,
                    if self.clear {
                        BlockFlags::NOTIFY_ALL
                    } else {
                        BlockFlags::UPDATE_KNOWN_SHAPE
                    },
                );
                if self.clear {
                    event.world.set_block_state(
                        &event.block_pos,
                        Block::AIR.default_state.id,
                        BlockFlags::UPDATE_KNOWN_SHAPE,
                    );
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn natural_break_updates_bell_poi_before_drop_listener()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{dimension::Dimension, poi_type::PoiType};
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(&pos, Block::BELL.default_state.id, BlockFlags::NOTIFY_ALL);
        let poi = || world.portal_poi.lock().unwrap().get_type(&pos);
        assert_eq!(poi(), Some(PoiType::Meeting));
        server.plugin_manager.register_blocking(
            Arc::new(PlaceStoneOnDrop { clear: false }),
            crate::plugin::EventPriority::Normal,
            None,
        );
        world.unsent_block_changes.lock().unwrap().clear();
        assert!(world.break_block_naturally(
            &pos,
            Some(ItemStack::new(1, &Item::IRON_PICKAXE)),
            false,
            BlockFlags::NOTIFY_ALL
        ));
        assert_eq!(world.get_block(&pos), &Block::STONE);
        assert_eq!(
            world.unsent_block_changes.lock().unwrap().get(&pos),
            Some(&Block::STONE.default_state.id)
        );
        assert_eq!(poi(), None);
        // A second writer replaced air with stone before the bell removal callbacks.
        let bell = Block::BELL.default_state.id;
        world.set_block_state(&pos, bell, BlockFlags::NOTIFY_ALL);
        assert_eq!(poi(), Some(PoiType::Meeting));
        let air = Block::AIR.default_state.id;
        let change = world
            .write_block_state_if(&pos, air, BlockFlags::NOTIFY_ALL, |_| true)
            .unwrap();
        world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
        world.on_block_state_set(&pos, change, air, BlockFlags::NOTIFY_ALL);
        let after_removal = poi();
        world.set_block_state(
            &pos,
            Block::NETHER_PORTAL.default_state.id,
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        assert_eq!(poi(), Some(PoiType::NetherPortal));
        world.set_block_state(&pos, bell, BlockFlags::NOTIFY_ALL);
        assert_eq!((after_removal, poi()), (None, Some(PoiType::Meeting)));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn silk_touch_drop_listener_replaces_infested_stone()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        world.set_block_state(
            &pos,
            Block::INFESTED_STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        server.plugin_manager.register_blocking(
            Arc::new(PlaceStoneOnDrop { clear: true }),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let mut pickaxe = ItemStack::new(1, &Item::IRON_PICKAXE);
        pickaxe.add_enchantment(&pumpkin_data::Enchantment::SILK_TOUCH, 1);
        assert!(world.break_block_naturally(&pos, Some(pickaxe), false, BlockFlags::NOTIFY_ALL));
        assert_eq!(world.get_block(&pos), &Block::AIR);
        assert_eq!(
            world.unsent_block_changes.lock().unwrap().get(&pos),
            Some(&Block::AIR.default_state.id)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn comparator_reads_honey_from_state_without_an_entity()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::blocks::redstone::{
            abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
        };
        use pumpkin_data::block_properties::{BeeNestLikeProperties, ComparatorLikeProperties};
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let mut hive = BeeNestLikeProperties::default(&Block::BEEHIVE);
        hive.honey_level = 4;
        world.set_block_state(
            &pos,
            hive.to_state_id(&Block::BEEHIVE),
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        world.remove_block_entity(&pos);
        let mut props = ComparatorLikeProperties::default(&Block::COMPARATOR);
        props.facing = HorizontalFacing::East;
        let state = props.to_state_id(&Block::COMPARATOR).to_state();
        assert_eq!(
            ComparatorBlock.get_power(&world, pos.west(), state, &Block::COMPARATOR),
            4
        );
        assert!(world.get_live_block_entity(&pos).is_none());
        world.level.shutdown().await;
        Ok(())
    }

    fn tick_comparator(world: &Arc<super::World>, side: &BlockPos) -> bool {
        use pumpkin_data::block_properties::ComparatorLikeProperties;
        world
            .block_registry
            .get_pumpkin_block(Block::COMPARATOR.id)
            .unwrap()
            .on_scheduled_tick(crate::block::OnScheduledTickArgs {
                world,
                block: &Block::COMPARATOR,
                position: side,
            });
        ComparatorLikeProperties::from_state_id(world.get_block_state_id(side)).powered
    }

    struct RemoveOnComparator(BlockPos, Mutex<Vec<BlockPos>>);

    impl EventRwHandler<BlockPhysicsEvent> for RemoveOnComparator {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let pos = self.0;
                let world = &event.world;
                if event.block_pos == pos.north() {
                    // Restore inside a neighbor cascade so both notifications are queued.
                    let old = world.get_live_block_entity(&pos).unwrap();
                    let nbt = block_record("minecraft:barrel", pos);
                    let new = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
                    assert!(world.restore_block_entity(Some(&old), &new, &nbt));
                } else if event.block_pos == pos.east() || event.block_pos == pos.west().west() {
                    let remove = {
                        let mut targets = self.1.lock().unwrap();
                        targets.push(event.block_pos);
                        targets.len() == 3 // First notification of the second restore.
                    };
                    if remove {
                        world.remove_block_entity(&pos);
                    }
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restore_stops_comparator_updates_after_removal()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{
            block_properties::{ComparatorLikeProperties, HorizontalFacing},
            dimension::Dimension,
        };
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = load_test_chunk(&world, pos);
        world.set_block_state(&pos, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
        world.set_block_state(
            &pos.west(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let downstream = pos.east().east();
        for (side, facing) in [
            (pos.east(), HorizontalFacing::West),
            (downstream, HorizontalFacing::West),
            (pos.west().west(), HorizontalFacing::East),
        ] {
            world.set_block_state(
                &side.down(),
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let mut props =
                ComparatorLikeProperties::from_state_id(Block::COMPARATOR.default_state.id);
            props.facing = facing;
            world.set_block_state(
                &side,
                props.to_state_id(&Block::COMPARATOR),
                BlockFlags::NOTIFY_ALL,
            );
            assert_eq!(
                world.get_block_state_id(&side),
                props.to_state_id(&Block::COMPARATOR)
            );
            assert!(!world.is_block_tick_scheduled(&side, &Block::COMPARATOR));
        }
        let handler = Arc::new(RemoveOnComparator(pos, Mutex::default()));
        server.plugin_manager.register_blocking(
            handler.clone(),
            crate::plugin::EventPriority::Normal,
            None,
        );
        world.update_neighbor(&pos.north(), &Block::BARREL);
        let targets = handler.1.lock().unwrap().clone();
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&pos.east()) && targets.contains(&pos.west().west()));
        let sides = [pos.east(), pos.west().west()];
        let advance = || {
            // Consume the next comparator batch at its scheduled delay.
            assert!(chunk.block_ticks.step_tick().is_empty());
            chunk
                .block_ticks
                .step_tick()
                .into_iter()
                .map(|t| t.position)
                .collect::<Vec<_>>()
        };
        world
            .get_live_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        for side in &sides {
            assert!(tick_comparator(&world, side));
            assert!(!world.is_block_tick_scheduled(side, &Block::COMPARATOR));
        }
        assert_eq!(advance(), [downstream]);
        assert!(tick_comparator(&world, &downstream));
        world.update_neighbor(&pos.north(), &Block::BARREL);
        assert_eq!(handler.1.lock().unwrap().len(), 3);
        assert!(world.get_live_block_entity(&pos).is_none());
        let due = advance();
        assert_eq!(due.len(), 2);
        for side in &sides {
            assert!(due.contains(side));
            assert!(!tick_comparator(&world, side));
        }
        assert_eq!(advance(), [downstream]);
        assert!(!tick_comparator(&world, &downstream));
        assert!(world.get_live_block_entity(&pos).is_none());
        server.shutdown().await;
        Ok(())
    }

    struct ReplaceShulkerOnDrop {
        calls: std::sync::atomic::AtomicUsize,
        viewer: Arc<crate::entity::player::simulated_player::SimulatedPlayer>,
    }
    impl EventRwHandler<BlockDropItemEvent> for ReplaceShulkerOnDrop {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockDropItemEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                match self
                    .calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                {
                    0 => event.cancelled = true,
                    1 => {
                        let pos = &event.block_pos;
                        let world = &event.world;
                        assert_eq!(
                            world.get_block(pos),
                            &Block::AIR,
                            "drop event before removal"
                        );
                        assert_eq!(
                            self.viewer.player().open_container_pos.load(),
                            None,
                            "detached shulker is still open"
                        );
                        world.set_block_state(
                            pos,
                            Block::SHULKER_BOX.default_state.id,
                            BlockFlags::UPDATE_KNOWN_SHAPE,
                        );
                        self.viewer
                            .use_block(pos, pumpkin_util::Hand::Right)
                            .unwrap();
                    }
                    _ => {}
                }
            })
        }
    }

    struct ReplaceOnTemplateClose(BlockPos);
    impl EventRwHandler<InventoryCloseEvent> for ReplaceOnTemplateClose {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut InventoryCloseEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world = event.player.world();
                let pos = self.0;
                if world.get_block(&pos) == &Block::BARREL {
                    world.set_block_state(
                        &pos,
                        Block::AIR.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    world.set_block_state(
                        &pos,
                        Block::BARREL.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    world
                        .get_block_entity(&pos)
                        .unwrap()
                        .get_inventory()
                        .unwrap()
                        .set_stack(0, ItemStack::new(3, &Item::DIAMOND));
                } else {
                    world.set_block_state(
                        &pos,
                        Block::DIRT.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn template_close_preserves_replacement_inventory_and_queues_live_state()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::generation::structure::template::BlockPlacer;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(40, 64, 40);
        let chunk = load_test_chunk(&world, pos);
        let viewer = server
            .spawn_simulated_player(
                &world,
                "TemplateViewer",
                pos.north().north().to_f64(),
                pumpkin_util::GameMode::Survival,
            )
            .await?;
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceOnTemplateClose(pos)),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
        let open = || -> Result<(), Box<dyn std::error::Error>> {
            world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::NOTIFY_ALL);
            viewer.use_block(&pos, pumpkin_util::Hand::Right)?;
            assert_eq!(viewer.player().open_container_pos.load(), Some(pos));
            Ok(())
        };
        open()?;
        placer.set_block_with_nbt(
            &pos.0,
            Block::BARREL.default_state,
            block_record("minecraft:barrel", pos),
        );
        placer.finalize();
        let inventory = || {
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
        };
        assert_eq!(inventory().get_stack(0).item_count, 3);

        world.set_block_entity_custom_data(
            &pos,
            "test",
            "marker",
            pumpkin_nbt::tag::NbtTag::Int(42),
        );
        chunk.mark_dirty(false);
        placer.set_block_with_nbt(
            &pos.0,
            Block::BARREL.default_state,
            block_record("minecraft:barrel", pos),
        );
        assert!(inventory().get_stack(0).is_empty());
        assert!(
            world
                .get_block_entity_custom_data(&pos, "test", "marker")
                .is_none()
        );
        assert!(chunk.is_dirty());
        let reload = ChunkData::from_bytes(&chunk.to_pump_bytes()?, pos.chunk_position())?;
        assert!(
            pending_record(&reload, pos)
                .unwrap()
                .get_compound("PumpkinCustomData")
                .is_none()
        );

        open()?;
        placer.set_block_state(&pos.0, Block::STONE.default_state);
        placer.finalize();
        assert_eq!(world.get_block(&pos), &Block::DIRT);
        world.queue_block_updates(&placer.changed_positions);
        assert_eq!(
            world.unsent_block_changes.lock().unwrap().get(&pos),
            Some(&Block::DIRT.default_state.id)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn strict_template_refreshes_tagged_inputs_over_stone()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::structure_block::{
            StructurePlacementSettings, capture_structure_template_from_world,
            place_structure_template_in_world,
        };
        use pumpkin_util::math::vector3::Vector3;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let source = pos.south().south();
        world.set_block_state(
            &source,
            Block::BARREL.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world
            .get_block_entity(&source)
            .unwrap()
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::NOTIFY_ALL);
        let capture = |at| {
            capture_structure_template_from_world(&world, at, Vector3::new(1, 1, 1), "test", &[])
        };
        let reader = pos.west();
        add_chest_reader(&world, reader, HorizontalFacing::East);
        let settings = StructurePlacementSettings {
            strict: true,
            ..Default::default()
        };
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        assert!(place_structure_template_in_world(
            &world,
            &capture(source),
            pos,
            &settings
        ));
        assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        assert!(tick_comparator(&world, &reader));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn strict_template_refreshes_a_replaced_barrel_without_neighbor_physics()
    -> Result<(), Box<dyn std::error::Error>> {
        check_strict_inventory_replacement(&Block::BARREL, true).await
    }

    #[tokio::test]
    async fn strict_template_refreshes_an_untagged_barrel_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        check_strict_inventory_replacement(&Block::BARREL, false).await
    }

    #[tokio::test]
    async fn strict_template_refreshes_the_other_chest_half_on_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        check_strict_inventory_replacement(&Block::CHEST, false).await
    }

    async fn check_strict_inventory_replacement(
        block: &'static Block,
        tagged: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::structure_block::{
            StructurePlacementSettings, capture_structure_template_from_world,
            place_structure_template_in_world,
        };
        use pumpkin_util::math::vector3::Vector3;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let (reader, facing) = if block == &Block::CHEST {
            pair_reloaded_chest(&world, pos)?;
            // Only the first half is in the template. The reader faces the untouched half.
            (pos.east().east(), HorizontalFacing::West)
        } else {
            world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
            (pos.west(), HorizontalFacing::East)
        };
        let mut template =
            capture_structure_template_from_world(&world, pos, Vector3::new(1, 1, 1), "test", &[]);
        if !tagged {
            let mut cell = template.palettes[0].blocks()[0].clone();
            cell.nbt = None;
            template.palettes[0] =
                pumpkin_world::generation::structure::template::Palette::new(vec![cell]);
        }
        add_chest_reader(&world, reader, facing);
        let inventory = world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap();
        inventory.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        assert!(tick_comparator(&world, &reader));
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        let settings = StructurePlacementSettings {
            strict: true,
            ..Default::default()
        };
        assert!(place_structure_template_in_world(
            &world, &template, pos, &settings
        ));
        assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        assert!(!tick_comparator(&world, &reader));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn processed_template_uses_the_final_entity_type()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::generation::structure::template::BlockPlacer;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = load_test_chunk(&world, pos);
        world.set_block_state(
            &pos,
            Block::TRAPPED_CHEST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let inventory = || {
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
        };
        inventory().set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        let mut nbt = block_record("minecraft:chest", pos);
        nbt.put_int("TemplateMarker", 17);
        let mut placer = super::block_placer::WorldBlockPlacer::new(&world);
        placer.set_block_with_nbt(&pos.0, Block::TRAPPED_CHEST.default_state, nbt);
        assert!(inventory().get_stack(0).is_empty());
        let installed = pending_record(&chunk, pos).unwrap();
        assert_eq!(installed.get_string("id"), Some("minecraft:trapped_chest"));
        assert_eq!(installed.get_int("TemplateMarker"), Some(17));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn template_queue_ignores_unloaded_positions_and_repeated_stale_states()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(5, 64, 5);
        load_test_chunk(&world, pos);
        let missing = BlockPos::new(320, 64, 320);
        world.set_block_state(
            &pos,
            Block::DIRT.default_state.id,
            BlockFlags::NOTIFY_LISTENERS,
        );
        world.queue_block_updates(&[
            (pos, Block::STONE.default_state.id),
            (missing, Block::STONE.default_state.id),
            (pos, Block::AIR.default_state.id),
        ]);
        let (current, queued_missing) = {
            let queued = world.unsent_block_changes.lock().unwrap();
            (queued.get(&pos).copied(), queued.contains_key(&missing))
        };
        assert_eq!(current, Some(Block::DIRT.default_state.id));
        assert!(!queued_missing);
        world.level.shutdown().await;
        Ok(())
    }

    struct RemoveOnClose(BlockPos, std::sync::atomic::AtomicUsize);
    impl EventRwHandler<InventoryCloseEvent> for RemoveOnClose {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut InventoryCloseEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                    let world = event.player.world();
                    world.set_block_state(
                        &self.0,
                        Block::AIR.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn explosion_drops_only_the_shulker_that_was_removed()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::explosion::{BlockInteraction, Explosion};
        use crate::plugin::EventPriority;
        use pumpkin_data::{data_component_impl::ContainerImpl, dimension::Dimension};
        use std::sync::atomic::{AtomicUsize, Ordering};

        use pumpkin_util::{GameMode, Hand};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(40, 64, 40);
        load_test_chunk(&world, pos);
        let viewer = server
            .spawn_simulated_player(
                &world,
                "BoxViewer",
                pos.north().north().to_f64(),
                GameMode::Creative,
            )
            .await?;
        let handler = Arc::new(ReplaceShulkerOnDrop {
            calls: AtomicUsize::new(0),
            viewer: viewer.clone(),
        });
        server
            .plugin_manager
            .register_blocking(handler.clone(), EventPriority::Normal, None);
        for cancelled in [true, false] {
            world.set_block_state(
                &pos,
                Block::SHULKER_BOX.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            world
                .get_live_block_entity(&pos)
                .and_then(crate::block::entities::BlockEntity::get_inventory)
                .ok_or("missing shulker")?
                .set_stack(0, ItemStack::new(3, &Item::DIAMOND));
            if !cancelled {
                viewer.use_block(&pos, Hand::Right)?;
                assert_eq!(viewer.player().open_container_pos.load(), Some(pos));
            }
            Explosion::new(4.0, pos.to_centered_f64(), BlockInteraction::Destroy).explode(&world);
            if cancelled {
                assert_eq!(handler.calls.load(Ordering::Relaxed), 1);
                assert_eq!(world.get_block(&pos), &Block::AIR);
                assert!(world.entities.load().is_empty());
            }
        }
        assert_eq!(handler.calls.load(Ordering::Relaxed), 2);
        assert_eq!(
            world.unsent_block_changes.lock().unwrap().get(&pos),
            Some(&Block::SHULKER_BOX.default_state.id)
        );
        let entities = world.entities.load_full();
        let mut drops = entities
            .iter()
            .filter_map(|entity| entity.get_item_entity());
        let item = drops.next().ok_or("missing shulker drop")?;
        assert!(drops.next().is_none(), "duplicated the shulker drop");
        let diamonds = {
            let stack = item.get_item_stack().lock().unwrap();
            let contents = stack
                .get_data_component::<ContainerImpl>()
                .ok_or("missing inventory")?;
            assert_eq!(contents.items[0].1.item, &Item::DIAMOND);
            contents.items[0].1.item_count
        };
        assert_eq!(diamonds, 3);
        assert_eq!(world.get_block(&pos), &Block::SHULKER_BOX);
        assert_eq!(viewer.player().open_container_pos.load(), Some(pos));

        // Closing the successor can itself remove the box from a plugin callback.
        let close = Arc::new(RemoveOnClose(pos, AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking(close.clone(), EventPriority::Normal, None);
        let player = viewer.player();
        let screen = player.current_screen_handler.lock().unwrap().clone();
        let cursor = screen.lock().unwrap().get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap() = ItemStack::new(2, &Item::EMERALD);
        player.on_handled_screen_closed();
        assert_eq!(close.1.load(Ordering::Relaxed), 1, "duplicate close");
        assert_eq!(world.get_block(&pos), &Block::AIR);
        assert!(cursor.lock().unwrap().is_empty());
        assert_eq!(viewer.inventory_count(&Item::EMERALD), 2);
        let state = Block::SHULKER_BOX.default_state.id;
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        viewer.use_block(&pos, Hand::Right)?;
        assert_eq!(player.open_container_pos.load(), Some(pos));
        viewer.disconnect().await?;
        server.shutdown().await;
        Ok(())
    }

    struct ReplaceOnClick(Arc<crate::entity::player::simulated_player::SimulatedPlayer>);
    impl EventRwHandler<InventoryClickEvent> for ReplaceOnClick {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut InventoryClickEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event
                    .clicked_item
                    .as_ref()
                    .is_some_and(|s| s.item == &Item::DIAMOND)
                {
                    let world = event.player.world();
                    let pos = event.player.open_container_pos.load().unwrap();
                    let flags = BlockFlags::NOTIFY_ALL;
                    let state = Block::SHULKER_BOX.default_state.id;
                    world.set_block_state(&pos, Block::AIR.default_state.id, flags);
                    world.set_block_state(&pos, state, flags);
                    let owner = world.get_block_entity(&pos).unwrap();
                    let stack = ItemStack::new(1, &Item::EMERALD);
                    owner.get_inventory().unwrap().set_stack(0, stack);
                    self.0.use_block(&pos, pumpkin_util::Hand::Right).unwrap();
                }
            })
        }
    }

    struct RemoveOnThrow(BlockPos);
    impl EventRwHandler<EntitySpawnEvent> for RemoveOnThrow {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type.parse::<u16>() == Ok(pumpkin_data::entity::EntityType::ITEM.id)
                {
                    event.world.set_block_state(
                        &self.0,
                        Block::AIR.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shulker_click_cannot_retarget_or_deadlock_on_throw()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::plugin::EventPriority;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_protocol::{
            VarInt,
            codec::item_stack_seralizer::OptionalItemStackHash,
            java::server::play::{SClickSlot, SlotActionType},
        };
        use pumpkin_util::{GameMode, Hand};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(40, 64, 40);
        load_test_chunk(&world, pos);
        let viewer = server
            .spawn_simulated_player(
                &world,
                "BoxClick",
                pos.north().north().to_f64(),
                GameMode::Survival,
            )
            .await?;
        world.set_block_state(
            &pos,
            Block::SHULKER_BOX.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let inventory = || {
            world
                .get_block_entity(&pos)
                .unwrap()
                .get_inventory()
                .unwrap()
        };
        inventory().set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        viewer.use_block(&pos, Hand::Right)?;
        let player = viewer.player();
        let packet = || SClickSlot {
            sync_id: VarInt(i32::from(
                player
                    .screen_handler_sync_id
                    .load(std::sync::atomic::Ordering::Relaxed),
            )),
            revision: VarInt(0),
            slot: 0,
            button: 0,
            mode: SlotActionType::Throw,
            length_of_array: VarInt(0),
            array_of_changed_slots: Vec::new(),
            carried_item: OptionalItemStackHash(None),
        };
        server.plugin_manager.register_blocking(
            Arc::new(ReplaceOnClick(viewer.clone())),
            EventPriority::Normal,
            None,
        );
        player.on_slot_click(packet(), &server);
        assert_eq!(
            inventory().get_stack(0).item,
            &Item::EMERALD,
            "stale click reached the replacement"
        );
        server.plugin_manager.register_blocking(
            Arc::new(RemoveOnThrow(pos)),
            EventPriority::Normal,
            None,
        );
        let (done, completed) = std::sync::mpsc::channel();
        let (actor, srv, click) = (player.clone(), server.clone(), packet());
        std::thread::spawn(move || {
            actor.on_slot_click(click, &srv);
            done.send(()).unwrap();
        });
        completed.recv_timeout(std::time::Duration::from_secs(5))?;
        assert_eq!(world.get_block(&pos), &Block::AIR);
        assert_eq!(player.open_container_pos.load(), None);
        let entities = world.entities.load_full();
        let mut drops = entities
            .iter()
            .filter_map(|entity| entity.get_item_entity());
        assert_eq!(
            drops.next().unwrap().get_item_stack().lock().unwrap().item,
            &Item::EMERALD
        );
        assert!(drops.next().is_none());
        viewer.disconnect().await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vacant_piston_restore_preserves_raw_data_until_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::block_entity_from_nbt;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let position = BlockPos::new(8, 64, 8);
        let chunk = load_test_chunk(&world, position);
        world.set_block_state(
            &position,
            Block::MOVING_PISTON.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert_eq!(world.get_block(&position), &Block::MOVING_PISTON);
        assert!(world.get_block_entity(&position).is_none());
        let mut nbt = block_record("minecraft:piston", position.east());
        world.add_block_entity_nbt(position, &nbt);
        world.migrate_pending_block_entities(position.chunk_position());
        assert!(pending_record(&chunk, position).is_none());
        nbt.put_int("x", position.0.x);
        nbt.put_float("progress", 1.0);
        nbt.put_int("RawMarker", 17);
        let piston = block_entity_from_nbt(&nbt).ok_or("invalid piston fixture")?;
        assert!(world.get_live_block_entity(&position).is_none());
        assert!(world.restore_block_entity(None, &piston, &nbt));
        assert!(!world.moving_blocks.is_empty());
        assert!(
            world
                .write_block_state_if(
                    &position,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                    |state| world.matches_block_entity_owner(&position, state, None)
                )
                .is_none()
        );
        let late = block_entity_from_nbt(&nbt).ok_or("missing delayed piston")?;
        world.add_block_entity_if_vacant(late.clone());
        assert!(!world.restore_block_entity(None, &late, &nbt));
        assert!(!world.restore_block_entity(Some(&late), &late, &nbt));
        assert!(world.is_registered_block_entity(&piston));

        assert_eq!(
            pending_record(&chunk, position).and_then(|tag| tag.get_int("RawMarker")),
            Some(17)
        );
        world.set_block_state(
            &position,
            Block::BARREL.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert!(world.moving_blocks.is_empty());
        piston.tick(&world);
        let stale = piston
            .as_any()
            .downcast_ref::<crate::block::entities::piston::PistonBlockEntity>()
            .ok_or("not a piston")?;
        stale.last_progress.store(0.5);
        stale.current_progress.store(0.5);
        stale.finish(&world);
        assert_eq!(stale.last_progress.load(), 0.5);
        assert_eq!(stale.current_progress.load(), 0.5);
        stale.current_progress.store(0.0);
        piston.tick(&world);
        assert_eq!(stale.current_progress.load(), 0.0);
        world.update_block_entity(&piston);
        let successor = pending_record(&chunk, position).ok_or("missing successor record")?;
        assert_eq!(successor.get_string("id"), Some("minecraft:barrel"));
        assert_eq!(successor.get_int("RawMarker"), None);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn block_entity_misses_do_not_create_records_and_stale_owners_allow_breaks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, furnace::FurnaceBlockEntity};

        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::block::block_break::BlockBreakEvent,
        };

        struct CancelBreak;
        impl EventRwHandler<BlockBreakEvent> for CancelBreak {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<crate::server::Server>,
                event: &'a mut BlockBreakEvent,
            ) -> BoxFuture<'a, ()> {
                event.cancelled = true;
                Box::pin(async {})
            }
        }

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let position = BlockPos::new(40, 64, 40);
        let chunk_pos = position.chunk_position();
        let chunk = load_test_chunk(&world, position);
        chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);

        let pot = position.east();
        let mut props = pumpkin_data::block_properties::DecoratedPotLikeProperties::default(
            &Block::DECORATED_POT,
        );
        props.cracked = true;
        chunk.set_block_absolute_y(9, 64, 8, props.to_state_id(&Block::DECORATED_POT));
        assert!(world.get_block_drops(&pot, None, None).is_empty());
        assert!(pending_record(&chunk, pot).is_none());
        assert!(world.get_existing_block_entity(&position).is_none());
        assert!(
            !world.block_entities.contains_key(&chunk_pos),
            "lookup miss left a map"
        );
        let stale: Arc<dyn BlockEntity> = Arc::new(FurnaceBlockEntity::new(position));
        assert!(!world.replace_block_entity(&stale, Arc::new(FurnaceBlockEntity::new(position))));
        assert!(
            !world.block_entities.contains_key(&chunk_pos),
            "rejected replace left a map"
        );

        assert!(world.get_block_entity(&position).is_some());
        assert!(world.block_entities.contains_key(&chunk_pos));
        chunk.set_block_absolute_y(8, 64, 8, Block::BARREL.default_state.id);
        assert!(world.get_block_entity(&position).is_none());
        assert!(world.get_live_block_entity(&position).is_some());
        world.migrate_pending_block_entities(chunk_pos);
        let replacement = world
            .get_block_entity(&position)
            .ok_or("missing repaired owner")?;
        assert_eq!(replacement.resource_location(), "minecraft:barrel");
        world.sync_block_entities_to_chunk(&chunk, false);
        let saved = pending_record(&chunk, position).ok_or("missing repaired record")?;
        assert_eq!(saved.get_string("id"), Some("minecraft:barrel"));
        chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
        assert!(world.break_block_naturally(&position, None, false, BlockFlags::SKIP_DROPS));
        assert!(world.get_live_block_entity(&position).is_none());
        assert!(pending_record(&chunk, position).is_none());
        world.set_block_state(
            &position,
            Block::BARREL.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        chunk.set_block_absolute_y(8, 64, 8, Block::DECORATED_POT.default_state.id);
        let player = server
            .spawn_simulated_player(
                &world,
                "PotBreaker",
                position.north().north().to_f64(),
                pumpkin_util::GameMode::Survival,
            )
            .await?;
        // The random world spawn can put this position inside spawn protection.
        player.set_permission_level(pumpkin_util::PermissionLvl::Four)?;
        player.player().inventory().set_stack_in_hand(
            pumpkin_util::Hand::Right,
            pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::IRON_PICKAXE),
        );
        assert!(player.player().break_block(&world, &position));
        assert_eq!(world.get_block(&position), &Block::AIR);
        assert!(world.get_live_block_entity(&position).is_none());
        assert!(pending_record(&chunk, position).is_none());
        server
            .plugin_manager
            .register_blocking(Arc::new(CancelBreak), EventPriority::Normal, None);
        chunk.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
        chunk.mark_dirty(false);
        assert!(!player.player().break_block(&world, &position));
        assert!(world.get_live_block_entity(&position).is_none());
        assert!(pending_record(&chunk, position).is_none());
        assert!(!chunk.is_dirty());
        player.disconnect().await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn placement_recovers_stale_records_and_preserves_valid_saved_data()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let furnace = BlockPos::new(8, 64, 8);
        let barrel = furnace.east();
        let chunk = load_test_chunk(&world, furnace);

        let mut namespace = NbtCompound::new();
        namespace.put_int("marker", 42);
        let mut custom_data = NbtCompound::new();
        custom_data.put_compound("test", namespace);
        for (position, saved_position, id, data_key) in [
            (furnace, furnace, "minecraft:sign", "BukkitValues"),
            (
                furnace.north(),
                furnace.north(),
                "plugin:furnace",
                "PumpkinCustomData",
            ),
            (
                furnace.south(),
                furnace,
                "minecraft:furnace",
                "PumpkinCustomData",
            ),
        ] {
            let mut stale = block_record(id, saved_position);
            stale.put_compound(data_key, custom_data.clone());
            world.add_block_entity_nbt(position, &stale);
            assert_eq!(world.get_block(&position), &Block::AIR);
            world.set_block_state(
                &position,
                Block::FURNACE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let entity = world
                .get_existing_block_entity(&position)
                .ok_or("furnace blocked by stale saved record")?;
            assert_eq!(entity.resource_location(), "minecraft:furnace");
            assert_eq!(entity.get_position(), position);
            assert!(
                !world.has_block_entity_custom_data(&position, "test", "marker"),
                "recovered furnace inherited custom data from {id} at {saved_position:?}"
            );
            let stored =
                pending_record(&chunk, position).ok_or("missing recovered furnace record")?;
            assert_eq!(stored.get_string("id"), Some("minecraft:furnace"));
            assert!(stored.get_compound("PumpkinCustomData").is_none());
            assert!(stored.get_compound("BukkitValues").is_none());
        }

        let mut saved = block_record(":barrel", barrel);
        saved.put_compound("BukkitValues", custom_data);
        pumpkin_inventory::sync_write_items_to_nbt(
            &[ItemStack::new(3, &Item::IRON_ORE)],
            &mut saved,
        );
        world.add_block_entity_nbt(barrel, &saved);
        world.set_block_state(
            &barrel,
            Block::BARREL.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.sync_block_entities_to_chunk(&chunk, true);
        let chunk_pos = barrel.chunk_position();
        let reopened = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
        world
            .level
            .loaded_chunks
            .insert(chunk_pos, std::sync::Arc::new(reopened));
        world.migrate_pending_block_entities(chunk_pos);
        let inventory = world
            .get_existing_block_entity(&barrel)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing saved barrel inventory")?;
        let item = inventory.get_stack(0);
        assert_eq!((item.get_item(), item.item_count), (&Item::IRON_ORE, 3));
        assert_eq!(
            world.get_block_entity_custom_data(&barrel, "test", "marker"),
            Some(pumpkin_nbt::tag::NbtTag::Int(42))
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn bed_placement_retains_both_bedrock_block_actors()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let foot = BlockPos::new(8, 64, 8);
        let chunk = load_test_chunk(&world, foot);
        let bed = &Block::RED_BED;
        let mut foot_state = BedProperties::default(bed);
        foot_state.part = BedPart::Foot;
        let head = foot.offset(foot_state.facing.to_offset());
        for pos in [foot, head] {
            world.set_block_state(
                &pos.down(),
                Block::STONE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
        }

        let state = foot_state.to_state_id(bed);
        let flags = BlockFlags::NOTIFY_ALL;
        let change = world
            .write_block_state_if(&foot, state, flags, |_| true)
            .ok_or("missing bed chunk")?;
        let owner = world.get_live_block_entity(&foot);
        let mut data = block_record("minecraft:bed", foot);
        data.put_int("marker", 42);
        let restored = crate::block::entities::block_entity_from_nbt(&data).ok_or("missing bed")?;
        assert!(world.restore_block_entity(owner.as_ref(), &restored, &data));
        world.on_block_state_set(&foot, change, state, flags);
        assert!(world.is_registered_block_entity(&restored));
        assert_eq!(world.get_block(&head), bed);
        assert_eq!(
            BedProperties::from_state_id(world.get_block_state_id(&head)).part,
            BedPart::Head
        );
        for pos in [foot, head] {
            let actor = world
                .bedrock_block_entity_data(world.get_block_state_id(&pos), pos)
                .ok_or("missing bed actor")?;
            assert_eq!(actor.get_string("id"), Some("Bed"));
        }
        assert!(pending_record(&chunk, head).is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn furnace_lookup_preserves_identity_through_placement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let state = Block::FURNACE.default_state.id;
        for (position, flags) in [
            (pos, BlockFlags::NOTIFY_ALL),
            (pos.east(), BlockFlags::SKIP_BLOCK_ADDED_CALLBACK),
        ] {
            let change = world
                .write_block_state_if(&position, state, flags, |_| true)
                .ok_or("missing chunk")?;
            let furnace = world
                .get_live_block_entity(&position)
                .ok_or("missing furnace before callback")?;
            let inventory = furnace
                .clone()
                .get_inventory()
                .ok_or("missing furnace inventory")?;
            inventory.set_stack(
                0,
                pumpkin_data::item_stack::ItemStack::new(3, &pumpkin_data::item::Item::IRON_ORE),
            );
            world.on_block_state_set(&position, change, state, flags);
            assert_eq!(inventory.get_stack(0).item_count, 3);
            assert!(world.is_registered_block_entity(&furnace));
            assert_eq!(furnace.resource_location(), "minecraft:furnace");
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn block_entity_retention_follows_copper_families_and_repairs_missing_owners()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let place = |block: &'static Block| {
            world.set_block_state(
                &pos,
                block.default_state.id,
                BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
            );
            world
                .get_live_block_entity(&pos)
                .ok_or("missing registered owner")
        };
        let wood = place(&Block::CHEST)?;
        let copper = place(&Block::COPPER_CHEST)?;
        assert!(!Arc::ptr_eq(&wood, &copper));
        let inventory = copper
            .clone()
            .get_inventory()
            .ok_or("missing copper chest inventory")?;
        inventory.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        world.set_block_state(
            &pos,
            Block::EXPOSED_COPPER_CHEST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert!(world.is_registered_block_entity(&copper));
        assert_eq!(inventory.get_stack(0).item_count, 3);
        let statue = place(&Block::COPPER_GOLEM_STATUE)?;
        assert!(Arc::ptr_eq(
            &statue,
            &place(&Block::OXIDIZED_COPPER_GOLEM_STATUE)?
        ));
        let furnace = place(&Block::FURNACE)?;
        world.remove_block_entity(&pos);
        let mut state =
            pumpkin_data::block_properties::FurnaceLikeProperties::default(&Block::FURNACE);
        state.lit = true;
        world.set_block_state(
            &pos,
            state.to_state_id(&Block::FURNACE),
            BlockFlags::empty(),
        );
        let repaired = world
            .get_live_block_entity(&pos)
            .ok_or("missing lit furnace")?;
        assert!(!Arc::ptr_eq(&furnace, &repaired));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn delayed_removal_drains_only_the_outgoing_furnace()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, furnace::FurnaceBlockEntity};
        use pumpkin_inventory::Inventory;
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        load_test_chunk(&world, pos);
        let install = || {
            world.set_block_state(
                &pos,
                Block::FURNACE.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            let furnace = Arc::new(FurnaceBlockEntity::new(pos));
            furnace
                .recipes_used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert("minecraft:iron_ingot_from_smelting_iron_ore".into(), 10);
            furnace.set_stack(0, ItemStack::new(3, &Item::IRON_ORE));
            world.add_block_entity(furnace.clone());
            furnace
        };
        let original = install();
        let chest = Block::CHEST.default_state.id;
        let flags = BlockFlags::NOTIFY_ALL;
        let change = world
            .write_block_state_if(&pos, chest, flags, |_| true)
            .ok_or("missing chunk")?;
        assert_eq!(original.get_stack(0).item_count, 3);
        let replacement = install();
        world.on_block_state_set(&pos, change, chest, flags);
        assert!(original.get_stack(0).is_empty());
        let remaining = |furnace: &FurnaceBlockEntity| {
            furnace
                .recipes_used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
        };
        assert_eq!((remaining(&original), remaining(&replacement)), (0, 1));
        assert_eq!(replacement.get_stack(0).item_count, 3);
        assert!(world.is_registered_block_entity(&(replacement as Arc<dyn BlockEntity>)));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn replaced_placement_preserves_command_block_settings()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, command_block::CommandBlockEntity};
        use std::sync::atomic::Ordering;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        assert!(world.level_info.load().game_rules.send_command_feedback);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = load_test_chunk(&world, pos);
        let state = Block::COMMAND_BLOCK.default_state.id;
        let flags = BlockFlags::NOTIFY_ALL;
        let change = world
            .write_block_state_if(&pos, state, flags, |_| true)
            .ok_or("missing chunk")?;
        let replacement = Arc::new(CommandBlockEntity::new(pos, false, false));
        world.add_block_entity(replacement.clone());
        world.on_block_state_set(&pos, change, state, flags);
        assert!(!replacement.track_output.load(Ordering::Relaxed));
        assert!(world.is_registered_block_entity(&(replacement as Arc<dyn BlockEntity>)));
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.send_command_feedback = false;
            info
        });
        world.set_block_state(&pos.east(), state, flags);
        assert_eq!(
            pending_record(&chunk, pos.east()).and_then(|nbt| nbt.get_bool("TrackOutput")),
            Some(false)
        );
        world.level.shutdown().await;
        Ok(())
    }

    fn add_chest_reader(world: &Arc<super::World>, reader: BlockPos, facing: HorizontalFacing) {
        let flags = BlockFlags::NOTIFY_ALL;
        world.set_block_state(&reader.down(), Block::STONE.default_state.id, flags);
        let mut props =
            pumpkin_data::block_properties::ComparatorLikeProperties::default(&Block::COMPARATOR);
        props.facing = facing;
        world.set_block_state(&reader, props.to_state_id(&Block::COMPARATOR), flags);
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
    }

    struct ReloadChestOnPhysics(BlockPos, std::sync::atomic::AtomicBool);

    impl EventRwHandler<BlockPhysicsEvent> for ReloadChestOnPhysics {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.block_pos == self.0.east()
                    && !self.1.swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    assert!(
                        event
                            .world
                            .load_block_entity_nbt(self.0, &NbtCompound::new())
                            .is_some()
                    );
                }
            })
        }
    }

    struct OnUnpack(BlockPos, fn(&Arc<super::World>, BlockPos));

    impl EventRwHandler<crate::plugin::api::events::world::loot_generate::LootGenerateEvent>
        for OnUnpack
    {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            _: &'a mut crate::plugin::api::events::world::loot_generate::LootGenerateEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let world =
                    server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
                (self.1)(&world, self.0);
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paired_chest_rejects_detached_hopper_input() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(40, 64, 40);
        let other = pos.east();
        load_test_chunk(&world, pos);
        let chest = pair_reloaded_chest(&world, pos)?;
        add_chest_reader(&world, other.east(), HorizontalFacing::West);
        world.remove_block_entity(&other);
        *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
        server.plugin_manager.register_blocking(
            Arc::new(OnUnpack(other, |world, pos| {
                world.remove_block_entity(&pos);
            })),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let input =
            crate::block::entities::hopper::HopperBlockEntity::get_container_at(&world, &other);
        assert!(world.get_live_block_entity(&other).is_none());
        assert!(input.is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn paired_chest_updates_after_unpack() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let pos = BlockPos::new(40, 64, 40);
        let other = pos.east();
        load_test_chunk(&world, pos);
        let chest = pair_reloaded_chest(&world, pos)?;
        world.remove_block_entity(&other);
        *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
        let (viewer, peer) =
            crate::entity::ai::test_support::java_sound_recipient(&server, &world, "LootViewer")?;
        viewer.set_gamemode(pumpkin_util::GameMode::Spectator);
        let registry = &world.block_registry;
        let menu =
            || registry.get_screen_handler_factory(&Block::CHEST, &viewer, &other, &server, &world);
        assert!(menu().is_none() && world.get_live_block_entity(&other).is_none());
        assert!(chest.loot_table.lock().unwrap().is_some());
        viewer.set_gamemode(pumpkin_util::GameMode::Survival);
        let waterlog = |target| {
            server.plugin_manager.register_blocking(
                Arc::new(OnUnpack(target, |world, pos| {
                    assert!(world.get_block_entity(&pos).is_some());
                    assert!(!world.is_block_tick_scheduled(&pos.east(), &Block::COMPARATOR));
                    if let Some(wet) =
                        Block::CHEST.set_waterlogged(world.get_block_state_id(&pos), true)
                    {
                        world.set_block_state(&pos, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
                    }
                })),
                crate::plugin::EventPriority::Normal,
                Some("waterlog".into()),
            );
        };

        // Without a comparator, only the opener can roll the second half.
        let mut packed = block_record("minecraft:chest", other);
        packed.put_string("LootTable", "minecraft:blocks/dirt".into());
        for target in [other, pos] {
            let dry = world.get_block_state_id(&target);
            world.add_block_entity_nbt(other, &packed);
            let clicked = world.get_existing_block_entity(&other).unwrap();
            assert!(clicked.has_loot_table());
            waterlog(target);
            assert!(menu().is_none(), "state changed at {target:?}");
            drop(server.plugin_manager.unregister_handlers("waterlog"));
            assert!(!clicked.has_loot_table());
            assert!(chest.loot_table.lock().unwrap().is_some());
            world.set_block_state(&target, dry, BlockFlags::UPDATE_KNOWN_SHAPE);
            world.remove_block_entity(&other);
        }

        waterlog(other);
        add_chest_reader(&world, other.east(), HorizontalFacing::West);
        assert!(menu().is_none());
        drop(server.plugin_manager.unregister_handlers("waterlog"));
        assert!(world.is_block_tick_scheduled(&other.east(), &Block::COMPARATOR));
        assert!(menu().is_some());
        assert!(
            chest
                .items
                .read()
                .unwrap()
                .iter()
                .any(|stack| stack.item == &Item::DIRT)
        );

        world.remove_block_entity(&other);
        *chest.loot_table.lock().unwrap() = Some("minecraft:blocks/dirt".into());
        server.plugin_manager.register_blocking(
            Arc::new(OnUnpack(other, |world, pos| {
                world.set_block_state(
                    &pos,
                    Block::BARREL.default_state.id,
                    BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            })),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let refused = menu().is_none();
        assert_eq!(world.get_block(&other), &Block::BARREL);
        assert!(refused);
        let client = viewer.client.java().unwrap();
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets = crate::entity::ai::test_support::read_java_packets_through_marker(
            &mut decoder,
            pumpkin_data::packet::CURRENT_MC_VERSION,
            1,
        )
        .await?;
        let key = b"container.spectatorCantOpen";
        assert!(
            packets
                .iter()
                .any(|packet| packet.payload.windows(key.len()).any(|part| part == key))
        );
        server.shutdown().await;
        Ok(())
    }

    fn pair_reloaded_chest(
        world: &Arc<super::World>,
        position: BlockPos,
    ) -> Result<Arc<crate::block::entities::chest::ChestBlockEntity>, Box<dyn std::error::Error>>
    {
        use crate::block::entities::chest::ChestBlockEntity;
        let neighbor = position.east();
        let block = &Block::CHEST;
        let mut properties = ChestLikeProperties::default(block);
        properties.facing = HorizontalFacing::North;
        properties.r#type = ChestType::Single;
        let flags = BlockFlags::NOTIFY_ALL;
        world.set_block_state(&neighbor, properties.to_state_id(block), flags);
        properties.r#type = ChestType::Left;
        let state = properties.to_state_id(block);
        let change = world
            .write_block_state_if(&position, state, flags, |_| true)
            .ok_or("missing chest chunk")?;
        let original = world
            .get_existing_block_entity(&position)
            .ok_or("missing original chest")?;
        let reloaded = Arc::new(ChestBlockEntity::new(position));
        assert!(world.replace_block_entity(&original, reloaded.clone()));
        assert_eq!(
            ChestLikeProperties::from_state_id(world.get_block_state_id(&neighbor)).r#type,
            ChestType::Single
        );

        world.on_block_state_set(&position, change, state, flags);

        assert_eq!(
            ChestLikeProperties::from_state_id(world.get_block_state_id(&neighbor)).r#type,
            ChestType::Right
        );
        assert!(world.is_registered_block_entity(
            &(reloaded.clone() as Arc<dyn crate::block::entities::BlockEntity>)
        ));
        Ok(reloaded)
    }

    fn check_chest_command_repairs(
        world: &Arc<super::World>,
        neighbor: BlockPos,
        check_pair: impl Fn(),
    ) {
        let dry = world.get_block_state_id(&neighbor);
        let wet = Block::CHEST.set_waterlogged(dry, true).unwrap();
        let flags = BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
        for state in [dry, wet, dry] {
            let input = crate::command::argument_types::block::BlockInput::new(
                &Block::CHEST,
                state,
                vec![],
                None,
            );
            let previous = world.get_block_state_id(&neighbor);
            let changed = world.place_block_input(&neighbor, &input, flags);
            assert_eq!(changed, previous != state);
            if changed {
                world.update_neighbours_on_block_set(&neighbor, previous);
            }
            check_pair();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chest_placement_pairs_after_reload_and_refreshes_both_comparator_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::blocks::redstone::{
            abstract_redstone_gate::RedstoneGateBlock, comparator::ComparatorBlock,
        };

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let position = BlockPos::new(47, 64, 40);
        let neighbor = position.east();
        let chunk = load_test_chunk(&world, position);
        let partner = load_test_chunk(&world, neighbor);
        let chest = pair_reloaded_chest(&world, position)?;
        let reader = position.west();
        add_chest_reader(&world, reader, HorizontalFacing::East);
        world
            .get_live_block_entity(&neighbor)
            .unwrap()
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        assert!(tick_comparator(&world, &reader));
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        world.remove_block_entity(&neighbor);
        assert!(world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        let run_tick = || {
            assert!(chunk.block_ticks.step_tick().is_empty());
            let due = chunk.block_ticks.step_tick();
            assert!(due.iter().any(|tick| tick.position == reader));
            tick_comparator(&world, &reader)
        };
        assert!(!run_tick());
        assert!(world.get_live_block_entity(&neighbor).is_none());
        let inventory: Arc<dyn pumpkin_inventory::Inventory> = chest.clone();
        for slot in 0..inventory.size() {
            inventory.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
        }
        assert!(tick_comparator(&world, &reader));
        assert_eq!(ComparatorBlock.get_output_level(&world, reader), 15);
        assert!(!world.is_block_tick_scheduled(&reader, &Block::COMPARATOR));
        let viewer = server
            .spawn_simulated_player(
                &world,
                "ChestViewer",
                position.north().north().to_f64(),
                pumpkin_util::GameMode::Creative,
            )
            .await?;
        let check_pair = || {
            // The rebuilt half can be loaded outside the ticking chunk.
            assert!(run_tick());
            assert_eq!(ComparatorBlock.get_output_level(&world, reader), 8);
            world.remove_block_entity(&neighbor);
            assert!(run_tick());
            assert_eq!(ComparatorBlock.get_output_level(&world, reader), 15);
        };
        viewer.use_block(&position, pumpkin_util::Hand::Right)?;
        assert_eq!(viewer.player().open_container_pos.load(), Some(position));
        viewer.player().close_handled_screen();
        check_pair();

        // A hopper can rebuild the missing half even when no items move.
        let combined =
            crate::block::entities::hopper::HopperBlockEntity::get_container_at(&world, &neighbor)
                .unwrap();
        assert_eq!(combined.size(), 54);
        check_pair();

        let dry = world.get_block_state_id(&neighbor);
        let wet = Block::CHEST.set_waterlogged(dry, true).unwrap();
        check_chest_command_repairs(&world, neighbor, check_pair);
        let placement = world
            .place_block_state_if(&neighbor, dry, BlockFlags::NOTIFY_ALL, |_| true)
            .unwrap();
        assert_eq!(placement.previous, dry);
        check_pair();

        let legacy = legacy_chunk(&partner)?;
        world
            .level
            .loaded_chunks
            .insert(neighbor.chunk_position(), Arc::new(legacy));
        world.migrate_pending_block_entities(neighbor.chunk_position());
        check_pair();

        world.set_block_state(&neighbor, wet, BlockFlags::UPDATE_KNOWN_SHAPE);
        assert!(
            !world.is_block_tick_scheduled(&reader, &Block::COMPARATOR),
            "silent update notified the opposite reader"
        );
        world.remove_block_entity(&neighbor);
        world.set_block_state(&neighbor, dry, BlockFlags::NOTIFY_ALL);
        check_pair();

        add_chest_reader(&world, neighbor.east(), HorizontalFacing::West);
        let reload = Arc::new(ReloadChestOnPhysics(neighbor, false.into()));
        server.plugin_manager.register_blocking(
            reload.clone(),
            crate::plugin::EventPriority::Normal,
            None,
        );
        let nbt = block_record("minecraft:chest", neighbor);
        let restored = crate::block::entities::block_entity_from_nbt(&nbt).unwrap();
        assert!(world.restore_block_entity(None, &restored, &nbt));
        assert!(reload.1.load(std::sync::atomic::Ordering::Relaxed));
        check_pair();

        server.shutdown().await;
        Ok(())
    }

    fn legacy_chunk(saved: &ChunkData) -> Result<ChunkData, Box<dyn std::error::Error>> {
        use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperJava};
        let bytes = saved.to_bytes()?;
        let mut cursor = std::io::Cursor::new(bytes.as_ref());
        let mut nbt = Nbt::read(&mut NbtReadHelperJava::new(&mut cursor))?;
        nbt.root_tag
            .child_tags
            .remove("PumpkinBlockEntityRecordsChecked");
        Ok(ChunkData::from_bytes(
            &nbt.write(),
            Vector2::new(saved.x, saved.z),
        )?)
    }

    #[tokio::test]
    async fn legacy_block_entity_recovery_survives_chunk_relighting()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_world::{
            ProtoChunk,
            chunk_system::chunk_state::{Chunk, StagedChunkEnum},
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk_pos = Vector2::new(0, 0);
        let furnace = BlockPos::new(8, 64, 8);
        let barrel = furnace.east();
        let saved = ChunkData::empty(0, 0);
        saved.set_block_absolute_y(8, 64, 8, Block::FURNACE.default_state.id);
        saved.set_block_absolute_y(9, 64, 8, Block::BARREL.default_state.id);
        saved.set_block_absolute_y(7, 64, 8, Block::TEST_INSTANCE_BLOCK.default_state.id);
        let mut bed = BedProperties::default(&Block::RED_BED);
        bed.facing = HorizontalFacing::South;
        for (z, part) in [(8, BedPart::Foot), (9, BedPart::Head)] {
            bed.part = part;
            saved.set_block_absolute_y(8, 80, z, bed.to_state_id(&Block::RED_BED));
        }
        let mut barrel_nbt = block_record("minecraft:barrel", barrel);
        let mut custom = NbtCompound::new();
        custom.put_int("marker", 42);
        barrel_nbt.put_compound("PumpkinCustomData", custom);
        saved
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(barrel, barrel_nbt.clone());
        let legacy = legacy_chunk(&saved)?;
        let mut proto = ProtoChunk::from_chunk_data(&legacy, &world.level.world_gen.load());
        proto.stage = StagedChunkEnum::Full;
        let mut chunk = Chunk::Proto(Box::new(proto));
        chunk.upgrade_to_level_chunk(&world.dimension, &LightingEngineConfig::Default);
        let Chunk::Level(chunk) = chunk else {
            return Err("relit chunk did not reach the level stage".into());
        };
        assert_eq!(
            chunk.section.get_block_absolute_y(8, 64, 8),
            Some(Block::FURNACE.default_state.id)
        );
        assert!(pending_record(&chunk, furnace).is_none());
        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
        let air = barrel.east();
        let mut stale = barrel_nbt.clone();
        stale.put_int("x", air.0.x);
        world.add_block_entity_nbt(air, &stale);
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chunk_pos);
        world.update_active_chunks();
        assert_eq!(
            world
                .bedrock_chunk_block_actors(&chunk)
                .iter()
                .filter(|actor| actor.get_string("id") == Some("Bed")
                    && actor.get_byte("color") == Some(14))
                .count(),
            2
        );
        assert_eq!(
            world
                .portal_poi
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_type(&furnace.west()),
            Some(pumpkin_data::poi_type::PoiType::TestInstance)
        );

        let reopened = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
        assert!(pending_record(&reopened, air).is_none());
        let recovered = pending_record(&reopened, furnace).ok_or("missing recovered furnace")?;
        assert_eq!(recovered.get_string("id"), Some("minecraft:furnace"));
        assert_eq!(pending_record(&reopened, barrel), Some(barrel_nbt));
        assert!(reopened.legacy_block_entity_positions().is_none());
        world
            .level
            .loaded_chunks
            .insert(chunk_pos, std::sync::Arc::new(reopened));
        world.set_block_state(&air, Block::BARREL.default_state.id, BlockFlags::NOTIFY_ALL);
        assert!(!world.custom_block_entity_data.contains_key(&air));
        world.level.shutdown().await;
        Ok(())
    }

    fn dense_furnace_anvil_fixture(
        chunk_pos: Vector2<i32>,
        full_sections: i32,
        misplaced: &[BlockPos],
    ) -> NbtCompound {
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::chunk::format::anvil::WORLD_DATA_VERSION;

        let mut furnace = NbtCompound::new();
        furnace.put_string("Name", "minecraft:furnace".into());
        let mut block_states = NbtCompound::new();
        block_states.put_list("palette", vec![NbtTag::Compound(furnace)]);

        let sections = (0..full_sections)
            .map(|y| {
                let mut section = NbtCompound::new();
                section.put_int("Y", y);
                section.put_compound("block_states", block_states.clone());
                NbtTag::Compound(section)
            })
            .collect();
        let mut legacy = NbtCompound::new();
        legacy.put_int("DataVersion", WORLD_DATA_VERSION);
        legacy.put_int("xPos", chunk_pos.x);
        legacy.put_int("zPos", chunk_pos.y);
        legacy.put_int("yPos", 0);
        legacy.put_string("Status", "minecraft:full".into());
        legacy.put_list("sections", sections);
        let mut records = Vec::new();
        for pos in misplaced {
            records.push(NbtTag::Compound(block_record("minecraft:furnace", *pos)));
        }
        let mut valid = block_record("minecraft:furnace", BlockPos::new(0, 0, 0));
        let mut custom = NbtCompound::new();
        custom.put_int("marker", 42);
        valid.put_compound("PumpkinCustomData", custom);
        records.push(NbtTag::Compound(valid));
        legacy.put_list("block_entities", records);
        legacy
    }

    #[tokio::test]
    async fn dense_legacy_block_entity_chunk_round_trips_in_pump_format()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_nbt::Nbt;
        use pumpkin_world::chunk::{
            format::pump::PumpFile,
            io::{FileIO, LoadedData, file_manager::ChunkFileManager},
            palette::BlockPalette,
        };

        // Sixteen full sections reach the old decoder limit. Recovery must save the next one too.
        const FULL_SECTIONS: i32 = 17;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk_pos = Vector2::new(0, 0);
        let below_sections = BlockPos::new(0, -1, 0);
        let above_sections = BlockPos::new(0, 300, 0);
        assert!(world.is_in_build_limit(below_sections));
        assert!(world.is_in_build_limit(above_sections));
        let misplaced = [
            BlockPos::new(-1, 0, 0),
            BlockPos::new(0, 10_000, 0),
            below_sections,
            above_sections,
        ];
        let legacy = dense_furnace_anvil_fixture(chunk_pos, FULL_SECTIONS, &misplaced);
        let chunk = Arc::new(ChunkData::from_bytes(
            &Nbt::from(legacy).write(),
            chunk_pos,
        )?);
        let converted = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
        for pos in misplaced {
            assert!(pending_record(&chunk, pos).is_some());
            assert!(pending_record(&converted, pos).is_none());
        }
        assert!(pending_record(&converted, BlockPos::new(0, 0, 0)).is_some());
        assert!(!chunk.is_dirty());

        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
        world.migrate_pending_block_entities(chunk_pos);
        assert!(chunk.is_dirty());

        let level_folder = &world.level.level_folder;
        let writer = ChunkFileManager::<PumpFile, ChunkData>::new(());
        writer
            .save_chunks(level_folder, vec![(chunk_pos, chunk)])
            .await?;
        writer.flush_all().await;
        drop(writer);

        let reader = ChunkFileManager::<PumpFile, ChunkData>::new(());
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        reader.fetch_chunks(level_folder, &[chunk_pos], tx).await;
        let reloaded = match rx.recv().await {
            Some(LoadedData::Loaded(chunk)) => chunk,
            Some(LoadedData::Error((_, error))) => return Err(error.into()),
            _ => return Err("recovered Pump chunk is missing".into()),
        };
        assert!(reloaded.legacy_block_entity_positions().is_none());
        let last = BlockPalette::SIZE as i32 - 1;
        let last_furnace = BlockPos::new(last, FULL_SECTIONS * BlockPalette::SIZE as i32 - 1, last);
        let retained_marker = {
            let records = reloaded
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert_eq!(records.len(), FULL_SECTIONS as usize * BlockPalette::VOLUME);
            assert!(misplaced.iter().all(|pos| !records.contains_key(pos)));
            assert_eq!(
                records
                    .get(&last_furnace)
                    .and_then(|record| record.get_string("id")),
                Some("minecraft:furnace")
            );
            records
                .get(&BlockPos::new(0, 0, 0))
                .and_then(|record| record.get_compound("PumpkinCustomData"))
                .and_then(|custom| custom.get_int("marker"))
        };
        assert_eq!(retained_marker, Some(42));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn free_creaking_damage_listener_changes_the_island_plan()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
        use crate::plugin::{
            BoxFuture, EventRwHandler, PluginManager,
            api::events::{
                EventPriority, block::block_physics::BlockPhysicsEvent,
                entity::entity_damage::EntityDamageEvent,
            },
        };
        use pumpkin_config::world::EntityIslandsConfig;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;
        use std::sync::Arc;

        struct Listener;
        impl EventRwHandler<BlockPhysicsEvent> for Listener {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<crate::server::Server>,
                _event: &'a mut BlockPhysicsEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(std::future::ready(()))
            }
        }
        impl EventRwHandler<EntityDamageEvent> for Listener {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<crate::server::Server>,
                _event: &'a mut EntityDamageEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let entities = (0..16)
            .map(|index| {
                let entity = Entity::new(
                    world.clone(),
                    Vector3::new(f64::from(index) * 256.0, 64.0, 0.0),
                    if index == 0 {
                        &EntityType::CREAKING
                    } else {
                        &EntityType::PIG
                    },
                );
                if index == 0 {
                    CreakingEntity::new(entity) as Arc<dyn EntityBase>
                } else {
                    Arc::new(entity) as Arc<dyn EntityBase>
                }
            })
            .collect::<Vec<_>>();
        let tickable: Vec<_> = entities.iter().collect();
        let config = EntityIslandsConfig::default();
        let unrelated = PluginManager::new(Vec::new());
        unrelated.register_blocking::<BlockPhysicsEvent, _>(
            Arc::new(Listener),
            EventPriority::Normal,
            None,
        );
        let plan = world
            .plan_entity_islands(&unrelated, &config, &entities, &tickable, &[])
            .ok_or("separated free Creaking fixture must plan in parallel")?;
        assert!(plan.islands.len() > 1);
        let relevant = PluginManager::new(Vec::new());
        relevant.register_blocking::<EntityDamageEvent, _>(
            Arc::new(Listener),
            EventPriority::Normal,
            None,
        );
        assert!(
            world
                .plan_entity_islands(&relevant, &config, &entities, &tickable, &[])
                .is_none()
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn idle_linked_creaking_connects_attackers_to_remote_heart_readers()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
        use crate::plugin::PluginManager;
        use pumpkin_config::world::EntityIslandsConfig;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let position = Vector3::new(0.5, 64.0, 0.5);
        let creaking =
            CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
        let mut entities = (0..16)
            .map(|index| {
                let x = match index {
                    0 => position.x,
                    1 => 50.5,
                    _ => f64::from(index) * 256.0,
                };
                Arc::new(Entity::new(
                    world.clone(),
                    Vector3::new(x, position.y, position.z),
                    &EntityType::PIG,
                )) as Arc<dyn EntityBase>
            })
            .collect::<Vec<_>>();
        entities.push(creaking.clone());
        // An idle protector can still be hit by the first ticking entity.
        let tickable: Vec<_> = entities[..16].iter().collect();
        let config = EntityIslandsConfig {
            unaudited_reach: 0.0,
            ..EntityIslandsConfig::default()
        };
        let plugins = PluginManager::new(Vec::new());
        let joined = || -> Result<bool, &'static str> {
            let plan = world
                .plan_entity_islands(&plugins, &config, &entities, &tickable, &[])
                .ok_or("fixture should have parallel islands")?;
            Ok(plan
                .islands
                .iter()
                .any(|island| island.contains(&0) && island.contains(&1)))
        };
        assert!(!joined()?);
        creaking.set_transient(BlockPos::new(30, 64, 0));
        assert!(joined()?);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn delayed_removal_does_not_retire_a_new_heart() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::block::entities::creaking_heart::CreakingHeartBlockEntity;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let position = BlockPos::new(8, 64, 8);
        let chunk_pos = position.chunk_position();
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        let heart = Block::CREAKING_HEART.default_state.id;
        let chest = Block::CHEST.default_state.id;
        world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL);
        let original = world
            .get_block_entity(&position)
            .ok_or("missing original heart")?;
        let replaced = world
            .write_block_state_if(&position, chest, BlockFlags::NOTIFY_ALL, |_| true)
            .ok_or("missing fixture chunk")?;
        assert_eq!(replaced.previous, heart);
        assert!(
            world
                .get_live_block_entity(&position)
                .is_some_and(|entity| entity.resource_location() == "minecraft:chest")
        );
        assert_eq!(
            world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL),
            chest
        );
        let newest = world
            .get_block_entity(&position)
            .ok_or("missing new heart")?;
        world.on_block_state_set(&position, replaced, chest, BlockFlags::NOTIFY_ALL);
        let newest = newest
            .as_any()
            .downcast_ref::<CreakingHeartBlockEntity>()
            .ok_or("wrong new type")?;
        assert!(newest.destroy_protector(&world, None, None, None));
        let original = original
            .as_any()
            .downcast_ref::<CreakingHeartBlockEntity>()
            .ok_or("wrong original type")?;
        assert!(!original.destroy_protector(&world, None, None, None));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_veins_keep_order_across_a_missing_neighbor()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        let edge = BlockPos::new(5, 64, 8);
        let inner = BlockPos::new(7, 64, 8);
        let order = [edge, inner, edge];
        for pos in [edge, inner] {
            chunk.set_block_absolute_y(pos.0.x as usize, 64, 8, Block::WATER.default_state.id);
        }
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(order.map(|pos| pos.as_long()).to_vec()),
        );
        world
            .level
            .loaded_chunks
            .insert(edge.chunk_position(), chunk.clone());
        let visited = std::cell::RefCell::new(Vec::new());
        world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
        assert!(visited.borrow().is_empty());

        world
            .level
            .loaded_chunks
            .insert(Vector2::new(-1, 0), ChunkData::empty_sync(-1, 0));
        world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
        assert_eq!(visited.into_inner(), order);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_retries_an_owner_reserved_as_a_neighbor()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::WaterLikeProperties;
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };
        use rustc_hash::FxHashSet;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let source = Block::WATER.default_state.id;
        let first = BlockPos::new(8, 64, 0);
        let second = BlockPos::new(8, 64, -16);
        let owner = ChunkData::empty_sync(0, 0);
        let north = ChunkData::empty_sync(0, -1);
        let outlet = ChunkData::empty_sync(0, -2);
        for (chunk, pos) in [(&owner, first), (&north, second)] {
            world
                .level
                .loaded_chunks
                .insert(pos.chunk_position(), chunk.clone());
            chunk.set_block_absolute_y(8, 64, 0, source);
            chunk.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
        }
        let loaded = Vector2::new(0, -2);
        world.finish_chunk_veins(&owner, |_| {
            // The last neighbor arrives while the first flow has north reserved.
            world.level.loaded_chunks.insert(loaded, outlet.clone());
            world.finish_sculk_veins(&FxHashSet::from_iter([loaded]));
            assert_eq!(
                world.get_block_state_id(&second.down()),
                Block::AIR.default_state.id
            );
        });
        world.finish_sculk_veins(&FxHashSet::default());
        let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
        assert_eq!(world.get_block_state_id(&second.down()), falling);
        assert!(
            north
                .custom_data
                .lock()
                .unwrap()
                .get_long_array(VeinRules::PENDING_VEINS)
                .is_none()
        );
        assert!(world.wet_vein_retries.is_empty());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_rechecks_discharged_water_after_reload()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{
            BubbleColumnLikeProperties, SculkSensorLikeProperties, SculkShriekerLikeProperties,
            WaterLikeProperties,
        };
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };
        use rustc_hash::FxHashSet;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        let owner = Vector2::new(0, 0);
        let mut sensor = SculkSensorLikeProperties::default(&Block::SCULK_SENSOR);
        sensor.waterlogged = true;
        let sensor = sensor.to_state_id(&Block::SCULK_SENSOR);
        let mut shrieker = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
        shrieker.waterlogged = true;
        shrieker.can_summon = true;
        let shrieker = shrieker.to_state_id(&Block::SCULK_SHRIEKER);
        let source = Block::WATER.default_state.id;
        let east = WaterLikeProperties { level: 1 }.to_state_id(&Block::WATER);
        let bubble = BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);
        let magma = Block::MAGMA_BLOCK.default_state.id;
        let stone = Block::STONE.default_state.id;
        let sculk = Block::SCULK.default_state.id;
        // One save before the first fluid tick. Enclosed growths cannot get a
        // neighbor update from an outlet, so only shape processing schedules water.
        let cases = [
            (64, sensor, sculk, sensor, east),
            (68, shrieker, sculk, shrieker, east),
            (72, source, magma, bubble, east),
            (76, source, stone, source, east),
            (80, sensor, sculk, sensor, stone),
            (84, shrieker, sculk, shrieker, stone),
        ];
        let mut marks = Vec::new();
        for (y, initial, floor, _, outlet) in cases {
            chunk.set_block_absolute_y(8, y, 8, initial);
            chunk.set_block_absolute_y(8, y - 1, 8, floor);
            for (x, z) in [(7, 8), (8, 7), (8, 9)] {
                chunk.set_block_absolute_y(x, y, z, sculk);
            }
            if outlet == stone {
                chunk.set_block_absolute_y(9, y, 8, stone);
                chunk.set_block_absolute_y(8, y + 1, 8, stone);
            }
            marks.push(BlockPos::new(8, y, 8).as_long());
        }
        chunk
            .custom_data
            .lock()
            .unwrap()
            .put(VeinRules::PENDING_VEINS, NbtTag::LongArray(marks));
        let saved = chunk.internal_to_pump_bytes()?;
        let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
        world.level.loaded_chunks.insert(owner, resumed.clone());
        world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
        for (y, _, _, expected, outlet) in cases {
            let pos = BlockPos::new(8, y, 8);
            assert_eq!(world.get_block_state_id(&pos), expected);
            assert_eq!(world.get_block_state_id(&pos.east()), outlet);
            if outlet == stone {
                assert!(world.is_fluid_tick_scheduled(&pos, &pumpkin_data::fluid::Fluid::WATER));
            }
        }
        world.finish_chunk_veins(&resumed, |_| panic!("already processed after loading"));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_resumes_after_neighbor_unload_without_ticking_twice()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::GlowLichenLikeProperties;
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 0);
        let owner = pos.chunk_position();
        let neighbor = pos.north().chunk_position();
        let north = ChunkData::empty_sync(0, -1);
        north.set_block_absolute_y(8, 64, 15, Block::STONE.default_state.id);
        for (encode, retain, discharged) in [
            |chunk: &ChunkData| Ok(chunk.internal_to_bytes()),
            ChunkData::internal_to_pump_bytes as fn(&ChunkData) -> _,
        ]
        .into_iter()
        .flat_map(|encode| {
            [
                (encode, true, false),
                (encode, false, false),
                (encode, false, true),
            ]
        }) {
            world.level.loaded_chunks.insert(neighbor, north.clone());
            let chunk = ChunkData::empty_sync(0, 0);
            let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
            wet.north = retain;
            wet.down = true;
            wet.waterlogged = true;
            let initial = if discharged {
                Block::WATER.default_state.id
            } else {
                wet.to_state_id(&Block::SCULK_VEIN)
            };
            chunk.set_block_absolute_y(8, 64, 0, initial);
            chunk.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
            world.level.loaded_chunks.insert(owner, chunk.clone());
            world.finish_chunk_veins(&chunk, |target| {
                let water = &pumpkin_data::fluid::Fluid::WATER;
                world
                    .block_registry
                    .get_pumpkin_fluid(water.id)
                    .unwrap()
                    .on_scheduled_tick(&world, water, &target);
                world.level.loaded_chunks.remove(&neighbor);
            });
            wet.down = false;
            let supported = if retain {
                wet.to_state_id(&Block::SCULK_VEIN)
            } else {
                Block::WATER.default_state.id
            };
            assert_eq!(world.get_block_state_id(&pos), supported);
            assert_eq!(world.get_block(&pos.down()), &Block::WATER);
            let saved = encode(&chunk)?;
            world.level.loaded_chunks.remove(&owner);
            world.level.loaded_chunks.insert(neighbor, north.clone());
            let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
            world.level.loaded_chunks.insert(owner, resumed.clone());
            world.finish_chunk_veins(&resumed, |_| {
                panic!("flow already completed before unloading")
            });
            assert_eq!(
                world.get_block_state_id(&pos),
                if retain || discharged {
                    supported
                } else {
                    Block::AIR.default_state.id
                }
            );
            assert!(
                resumed
                    .custom_data
                    .lock()
                    .unwrap()
                    .get_long_array(VeinRules::PENDING_VEINS)
                    .is_none()
            );
            if !retain {
                continue;
            }
            resumed.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
            world.finish_chunk_veins(&resumed, |_| {
                resumed.set_block_absolute_y(8, 64, 0, Block::STONE.default_state.id);
            });
            assert_eq!(world.get_block(&pos), &Block::STONE);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_handles_partial_face_removal_and_discharge()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };
        use rustc_hash::FxHashSet;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        let pos = BlockPos::new(8, 64, 8);
        let owner = pos.chunk_position();
        world.level.loaded_chunks.insert(owner, chunk.clone());
        let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
        wet.waterlogged = true;
        wet.north = true;
        wet.down = true;
        let air = Block::AIR.default_state.id;
        let source = Block::WATER.default_state.id;
        let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
        for (initial, expected) in [(wet.to_state_id(&Block::SCULK_VEIN), air), (source, source)] {
            chunk.set_block_absolute_y(8, 64, 8, initial);
            chunk.set_block_absolute_y(8, 63, 8, air);
            chunk.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
            world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
            assert_eq!(world.get_block_state_id(&pos.down()), falling);
            assert_eq!(world.get_block_state_id(&pos), expected);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn generated_wet_vein_defers_only_its_owner_unload()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
        use std::{sync::atomic::Ordering, time::Duration};

        let folder = tempfile::tempdir()?;
        let pos = BlockPos::new(3960, 160, 2472);
        let owner = pos.chunk_position();
        let other = Vector2::new(owner.x + 1, owner.y);
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        set_test_ticket(&world, owner, true);
        set_test_ticket(&world, other, true);
        let chunk = world.level.get_or_fetch_chunk(owner, Arc::clone).await;
        world.level.get_or_fetch_chunk(other, |_| ()).await;
        let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
        wet.down = true;
        wet.waterlogged = true;
        chunk.set_block_absolute_y(8, 160, 8, wet.to_state_id(&Block::SCULK_VEIN));
        chunk.set_block_absolute_y(8, 159, 8, Block::AIR.default_state.id);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        chunk.mark_dirty(true);

        // Pause after the fluid changes the world, before the final shape write.
        let (flowed, mut barrier) = tokio::sync::mpsc::unbounded_channel();
        let (resume, paused) = std::sync::mpsc::channel();
        let worker = world.clone();
        let flow = tokio::task::spawn_blocking(move || {
            worker.finish_chunk_veins(&chunk, |target| {
                let water = &pumpkin_data::fluid::Fluid::WATER;
                worker
                    .block_registry
                    .get_pumpkin_fluid(water.id)
                    .unwrap()
                    .on_scheduled_tick(&worker, water, &target);
                flowed.send(()).unwrap();
                paused.recv_timeout(Duration::from_secs(10)).unwrap();
            });
        });
        tokio::time::timeout(Duration::from_secs(5), barrier.recv())
            .await?
            .ok_or("missing water update")?;
        set_test_ticket(&world, owner, false);
        set_test_ticket(&world, other, false);
        world.level.should_unload.store(true, Ordering::Relaxed);
        world.level.level_channel.notify();
        wait_until(Duration::from_secs(5), || {
            !world.level.is_chunk_loaded(&other)
        })
        .await?;
        assert!(world.level.is_chunk_loaded(&owner));
        resume.send(())?;
        flow.await?;
        wait_until(Duration::from_secs(5), || {
            !world.level.is_chunk_loaded(&owner)
        })
        .await?;
        server.shutdown().await;

        let reopened = crate::entity::ai::test_support::server(&folder).await?;
        let next = reopened
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing reopened overworld")?;
        set_test_ticket(&next, owner, true);
        let resumed = next.level.get_or_fetch_chunk(owner, Arc::clone).await;
        assert!(
            resumed
                .custom_data
                .lock()
                .unwrap()
                .get_long_array(VeinRules::PENDING_VEINS)
                .is_none()
        );
        assert_eq!(next.get_block_state_id(&pos), Block::AIR.default_state.id);
        assert_eq!(
            next.get_block_state_id(&pos.down()),
            WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER)
        );
        reopened.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_releases_neighbors_after_reservation_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(0, 64, 0);
        let owner = ChunkData::empty_sync(0, 0);
        let north = ChunkData::empty_sync(0, -1);
        let west = ChunkData::empty_sync(-1, 0);
        let corner = ChunkData::empty_sync(-1, -1);
        for chunk in [&owner, &corner, &west, &north] {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(chunk.x, chunk.z), chunk.clone());
        }
        owner.set_block_absolute_y(0, 64, 0, Block::WATER.default_state.id);
        owner.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        let conflict = world.level.reserve_vein_owner(&north).unwrap();
        world.finish_chunk_veins(&owner, |_| panic!("flow started without its neighbors"));
        assert!(world.level.reserve_vein_owner(&west).is_some());
        assert!(world.level.reserve_vein_owner(&corner).is_some());
        drop(conflict);

        let called = std::cell::Cell::new(false);
        world.finish_chunk_veins(&owner, |_| {
            assert!(world.level.reserve_vein_owner(&north).is_none());
            assert!(!called.replace(true));
        });
        assert!(called.get());
        assert!(world.level.reserve_vein_owner(&north).is_some());
        assert!(world.level.reserve_vein_owner(&owner).is_some());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn generated_wet_vein_ticks_before_shape_update_after_neighbor_load()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::{
            chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules,
        };
        use rustc_hash::FxHashSet;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 0);
        let owner = pos.chunk_position();
        let neighbor = pos.north().chunk_position();
        for hole in [true, false] {
            for retain in [true, false] {
                let chunk = ChunkData::empty_sync(0, 0);
                let mut vein = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
                vein.waterlogged = true;
                vein.down = hole || retain;
                vein.north = !hole || retain;
                let initial = vein.to_state_id(&Block::SCULK_VEIN);
                chunk.set_block_absolute_y(8, 64, 0, initial);
                let stone = Block::STONE.default_state.id;
                let air = Block::AIR.default_state.id;
                chunk.set_block_absolute_y(7, 64, 0, stone);
                chunk.set_block_absolute_y(8, 64, 1, stone);
                if !hole {
                    chunk.set_block_absolute_y(8, 63, 0, stone);
                    chunk.set_block_absolute_y(9, 63, 0, stone);
                }
                chunk.custom_data.lock().unwrap().put(
                    VeinRules::PENDING_VEINS,
                    NbtTag::LongArray(vec![pos.as_long()]),
                );
                world.level.loaded_chunks.insert(owner, chunk.clone());
                world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
                assert_eq!(world.get_block_state_id(&pos), initial);
                assert_eq!(world.get_block_state_id(&pos.east()), air);

                let saved = chunk.internal_to_bytes();
                let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
                world.level.loaded_chunks.insert(owner, resumed.clone());
                let north = ChunkData::empty_sync(0, -1);
                if hole {
                    north.set_block_absolute_y(8, 64, 15, stone);
                } else {
                    north.set_block_absolute_y(8, 63, 15, stone);
                }
                world.level.loaded_chunks.insert(neighbor, north);
                let outlet = if hole { pos.down() } else { pos.east() };
                world.set_block_light_level(&outlet, 12);
                assert_eq!(world.get_block_light_level(&outlet), Some(12));
                world.forced_chunks.lock().unwrap().insert(neighbor);
                world.update_active_chunks();

                let water = WaterLikeProperties {
                    level: if hole { 8 } else { 1 },
                }
                .to_state_id(&Block::WATER);
                vein.down = !hole;
                vein.north = hole;
                assert_eq!(
                    world.get_block_state_id(&pos),
                    if retain {
                        vein.to_state_id(&Block::SCULK_VEIN)
                    } else {
                        air
                    }
                );
                assert_eq!(
                    world.get_block_state_id(&pos.down()),
                    if hole { water } else { stone }
                );
                assert_eq!(
                    world.get_block_state_id(&pos.north()),
                    if hole { stone } else { water }
                );
                assert_eq!(
                    world.get_block_state_id(&pos.east()),
                    if hole { air } else { water }
                );
                world.level.light_engine.drain_queued(&world.level);
                assert_eq!(world.get_block_light_level(&outlet), Some(0));
                assert!(
                    resumed
                        .custom_data
                        .lock()
                        .unwrap()
                        .get_long_array(VeinRules::PENDING_VEINS)
                        .is_none()
                );
                resumed.set_block_absolute_y(8, 64, 0, initial);
                world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
                assert_eq!(world.get_block_state_id(&pos), initial);
                world.forced_chunks.lock().unwrap().remove(&neighbor);
                world.update_active_chunks();
                world.level.loaded_chunks.remove(&neighbor);
                world.level.loaded_chunks.remove(&owner);
            }
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn heart_replacement_keeps_the_updated_furnace_state()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::FurnaceLikeProperties;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk.clone());
        world.set_block_state(
            &pos,
            Block::CREAKING_HEART.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let detached = world.get_block_entity(&pos).ok_or("missing heart")?;
        let furnace = Block::FURNACE.default_state.id;
        let change = world
            .write_block_state_if(&pos, furnace, BlockFlags::NOTIFY_ALL, |_| true)
            .ok_or("missing chunk")?;
        let mut props = FurnaceLikeProperties::from_state_id(furnace);
        props.lit = true;
        let lit = props.to_state_id(&Block::FURNACE);
        world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
        world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
        assert_eq!(world.get_block_state_id(&pos), lit);
        let placed = world.get_live_block_entity(&pos).ok_or("missing furnace")?;
        assert_eq!(placed.resource_location(), "minecraft:furnace");

        // A late migration snapshot must not restore the removed heart.
        world.update_block_entity(&detached);
        assert!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&pos)
                .is_none_or(|nbt| nbt.get_string("id") == Some(placed.resource_location()))
        );
        // A listener that placed a whole new furnace already initialized its inventory.
        world.set_block_state(
            &pos,
            Block::CREAKING_HEART.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let change = world
            .write_block_state_if(&pos, furnace, BlockFlags::NOTIFY_ALL, |_| true)
            .ok_or("missing chunk")?;
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
        let nested = world
            .get_live_block_entity(&pos)
            .ok_or("missing nested furnace")?;
        world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
        assert!(
            world
                .get_live_block_entity(&pos)
                .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &nested))
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn failed_summon_restores_the_original_skull_and_its_plugin_data()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::world::BlockFlags;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(7, 65, 8);
        let chunk = load_test_chunk(&world, pos);
        let skull = Block::WITHER_SKELETON_SKULL.default_state.id;
        world.set_block_state(&pos, skull, BlockFlags::NOTIFY_ALL);
        let original = world.get_live_block_entity(&pos).ok_or("missing skull")?;
        world.set_block_entity_custom_data(
            &pos,
            "test",
            "marker",
            pumpkin_nbt::tag::NbtTag::Int(42),
        );
        let mut raw = pending_record(&chunk, pos).unwrap();
        raw.put_int("ForeignField", 73);
        raw.put_string("CustomName", "old".to_owned());
        raw.put_compound("profile", NbtCompound::new());
        raw.put_compound("BukkitValues", NbtCompound::new());
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .insert(pos, raw);
        let other = pos.east();
        assert_eq!(world.get_block(&other), &Block::AIR);
        assert!(!world.clear_summon_blocks(&[(pos, skull), (other, skull)]));
        assert_eq!(world.get_block_state_id(&pos), skull);
        let restored = pending_record(&chunk, pos).unwrap();
        assert_eq!(restored.get_int("ForeignField"), Some(73));
        for key in ["CustomName", "profile", "BukkitValues"] {
            assert!(!restored.child_tags.contains_key(key));
        }
        assert!(
            world
                .get_live_block_entity(&pos)
                .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &original))
        );
        assert_eq!(
            world.get_block_entity_custom_data(&pos, "test", "marker"),
            Some(pumpkin_nbt::tag::NbtTag::Int(42))
        );
        world.sync_block_entities_to_chunk(&chunk, true);
        assert_eq!(
            pending_record(&chunk, pos).and_then(|tag| tag
                .get_compound("PumpkinCustomData")?
                .get_compound("test")?
                .get_int("marker")),
            Some(42)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn summon_updates_support_only_after_the_last_write_succeeds()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let arm = BlockPos::new(7, 65, 8);
        let other = BlockPos::new(9, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(arm.chunk_position(), ChunkData::empty_sync(0, 0));
        let iron = Block::IRON_BLOCK.default_state.id;
        let torch = Block::TORCH.default_state.id;
        world.set_block_state(&arm, iron, BlockFlags::NOTIFY_ALL);
        world.set_block_state(&arm.up(), torch, BlockFlags::NOTIFY_ALL);
        let cells = [(arm, iron), (other, iron)];
        assert!(!world.clear_summon_blocks(&cells));
        assert_eq!(world.get_block_state_id(&arm), iron);
        assert_eq!(world.get_block_state_id(&arm.up()), torch);

        world.set_block_state(&other, iron, BlockFlags::NOTIFY_ALL);
        assert!(world.clear_summon_blocks(&cells));
        assert!(world.get_block_state(&arm.up()).is_air());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn heart_removal_updates_support_after_a_silent_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(8, 64, 8);
        let above = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::CREAKING_HEART.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(
            &above,
            Block::TORCH.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let air = Block::AIR.default_state.id;
        let change = world
            .write_block_state_if(&pos, air, BlockFlags::NOTIFY_LISTENERS, |_| true)
            .ok_or("missing chunk")?;
        world.set_block_state(
            &pos,
            Block::CAVE_AIR.default_state.id,
            BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        assert_eq!(world.get_block(&above), &Block::TORCH);
        world.on_block_state_set(&pos, change, air, BlockFlags::NOTIFY_ALL);
        assert_eq!(world.get_block(&pos), &Block::CAVE_AIR);
        assert!(world.get_block_state(&above).is_air());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn suspended_creaking_releases_pending_home_ticket()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase,
            mob::{Mob, creaking::CreakingEntity},
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_world::chunk::ChunkData;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(0, 64, 0);
        let chunk = pos.chunk_position();
        let home = BlockPos::new(32, 64, 0);
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 0));
        world.level.mark_chunks_as_newly_watched(&[chunk]);
        let protector = CreakingEntity::new(Entity::new(
            world.clone(),
            pos.to_centered_f64(),
            &EntityType::CREAKING,
        ));
        protector.set_transient(home);
        let entities: [Arc<dyn EntityBase>; 1] = [protector.clone()];
        let mut active = rustc_hash::FxHashSet::default();
        active.insert(chunk);
        assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
        assert!(!protector.prepare_mob_tick());
        assert!(world.level.is_chunk_retained(&home.chunk_position()));

        active.clear();
        let other_folder = tempfile::tempdir()?;
        let other = crate::entity::ai::test_support::world(&other_folder);
        assert!(other.tickable_entities(&entities, &active).is_empty());
        assert!(world.level.is_chunk_retained(&home.chunk_position()));
        other.level.shutdown().await;
        assert!(world.tickable_entities(&entities, &active).is_empty());
        assert!(world.level.is_chunk_retained(&chunk));
        assert!(!world.level.is_chunk_retained(&home.chunk_position()));

        active.insert(chunk);
        assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
        assert!(!protector.prepare_mob_tick());
        assert!(world.level.is_chunk_retained(&home.chunk_position()));
        protector.release_chunk_tickets();
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn reloaded_heart_retry_runs_without_another_neighbor_update()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{
            Axis, CreakingHeartLikeProperties, CreakingHeartState, PaleOakWoodLikeProperties,
        };
        use pumpkin_world::{
            chunk::{ChunkData, format::anvil::SingleChunkDataSerializer},
            tick::TickPriority,
        };

        let pos = BlockPos::new(15, 64, 8);
        let chunk_pos = pos.chunk_position();
        let log = PaleOakWoodLikeProperties { axis: Axis::X }.to_state_id(&Block::PALE_OAK_LOG);
        let (drained, saved) = {
            let folder = tempfile::tempdir()?;
            let world = crate::entity::ai::test_support::world(&folder);
            let chunk = ChunkData::empty_sync(0, 0);
            let heart = CreakingHeartLikeProperties {
                axis: Axis::X,
                natural: true,
                creaking_heart_state: CreakingHeartState::Uprooted,
            };
            chunk.set_block_absolute_y(14, 64, 8, log);
            chunk.set_block_absolute_y(15, 64, 8, heart.to_state_id(&Block::CREAKING_HEART));
            world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
            chunk.mark_dirty(false);
            world.level.schedule_persistent_block_tick(
                &Block::CREAKING_HEART,
                pos,
                1,
                TickPriority::Normal,
            );
            assert!(chunk.is_dirty());
            let due = world
                .level
                .get_tick_data(&rustc_hash::FxHashSet::default(), 0);
            let [check] = due.block_ticks.as_slice() else {
                return Err("expected exactly one heart check".into());
            };
            assert_eq!(check.position, pos);
            assert_eq!(check.value, &Block::CREAKING_HEART);

            // The save worker clears dirty before serializing. Pause dispatch until
            // this snapshot has missed the drained check.
            chunk.mark_dirty(false);
            let snapshot = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
            assert!(!snapshot.block_ticks.is_scheduled(pos, check.value));
            assert!(!chunk.is_dirty());
            world
                .block_registry
                .get_pumpkin_block(check.value.id)
                .ok_or("missing heart behavior")?
                .on_scheduled_tick(crate::block::OnScheduledTickArgs {
                    world: &world,
                    block: check.value,
                    position: &check.position,
                });
            assert!(world.is_block_tick_scheduled(&pos, check.value));
            assert!(
                chunk.is_dirty(),
                "the retry must supersede the empty snapshot"
            );
            let saved = chunk.to_pump_bytes()?;
            world.level.shutdown().await;
            (snapshot, saved)
        };

        let retried = ChunkData::from_bytes(&saved, chunk_pos)?;
        assert!(
            retried
                .block_ticks
                .is_scheduled(pos, &Block::CREAKING_HEART)
        );
        for chunk in [drained, retried] {
            let folder = tempfile::tempdir()?;
            let world = crate::entity::ai::test_support::world(&folder);
            world
                .level
                .loaded_chunks
                .insert(chunk_pos, std::sync::Arc::new(chunk));
            world
                .forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(chunk_pos);
            world.update_active_chunks();
            let neighbor = ChunkData::empty_sync(1, 0);
            neighbor.set_block_absolute_y(0, 64, 8, log);
            world
                .level
                .loaded_chunks
                .insert(pos.east().chunk_position(), neighbor);
            for _ in 0..20 {
                world.tick_chunks();
            }
            let state = CreakingHeartLikeProperties::from_state_id(world.get_block_state_id(&pos));
            assert_eq!(state.creaking_heart_state, CreakingHeartState::Dormant);
            world.level.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn recovered_natural_heart_ticks_without_a_block_entity_lookup()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::block_properties::{CreakingHeartLikeProperties, CreakingHeartState};
        use pumpkin_nbt::Nbt;
        use pumpkin_world::chunk::{
            ChunkData,
            format::anvil::{SingleChunkDataSerializer, WORLD_DATA_VERSION},
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk_pos = Vector2::new(0, 0);
        let position = BlockPos::new(8, 64, 8);
        let mut legacy = NbtCompound::new();
        legacy.put_int("DataVersion", WORLD_DATA_VERSION);
        legacy.put_int("xPos", chunk_pos.x);
        legacy.put_int("zPos", chunk_pos.y);
        legacy.put_int("yPos", 0);
        legacy.put_string("Status", "minecraft:full".to_string());
        let mut section = NbtCompound::new();
        section.put_int("Y", 4);
        legacy.put_list(
            "sections",
            vec![pumpkin_nbt::tag::NbtTag::Compound(section)],
        );
        let chunk = ChunkData::from_bytes(&Nbt::from(legacy).write(), chunk_pos)?;
        let mut props = CreakingHeartLikeProperties::default(&Block::CREAKING_HEART);
        props.creaking_heart_state = CreakingHeartState::Dormant;
        props.natural = true;
        let state = props.to_state_id(&Block::CREAKING_HEART);
        chunk.set_block_absolute_y(8, 64, 8, state);
        let chunk = std::sync::Arc::new(chunk);
        assert!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
        world.level.loaded_chunks.insert(chunk_pos, chunk);
        assert_eq!(world.get_block_state_id(&position), state);
        assert_eq!(world.get_block(&position.up()), &Block::AIR);
        assert_eq!(world.get_block(&position.down()), &Block::AIR);

        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chunk_pos);
        world.update_active_chunks();
        let heart = world
            .block_entities
            .get(&chunk_pos)
            .and_then(|entities| entities.get(&position).cloned())
            .ok_or("migration must register the heart before any lookup")?;
        heart.tick(&world);
        heart.tick(&world);
        let updated = world.get_block_state_id(&position);
        assert_eq!(
            CreakingHeartLikeProperties::from_state_id(updated).creaking_heart_state,
            CreakingHeartState::Uprooted
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn merge_entity_records_replaces_everything_in_a_live_chunk() {
        let stale = Uuid::from_u128(1);
        let fresh = Uuid::from_u128(2);
        let mut data = vec![record(Some(stale), "minecraft:piglin")];

        merge_entity_records(
            &mut data,
            true,
            vec![record(Some(fresh), "minecraft:zombie")],
        );

        assert_eq!(ids(&data), ["minecraft:zombie"]);
        assert_eq!(data[0].get_uuid("UUID"), Some(fresh));
    }

    #[test]
    fn merge_entity_records_empties_a_live_chunk_with_no_entities_left() {
        let mut data = vec![
            record(Some(Uuid::from_u128(1)), "minecraft:piglin"),
            record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
        ];

        merge_entity_records(&mut data, true, Vec::new());

        assert!(data.is_empty());
    }

    #[test]
    fn merge_entity_records_keeps_unspawned_records_of_a_dormant_chunk() {
        let dormant = Uuid::from_u128(1);
        let mut data = vec![record(Some(dormant), "minecraft:piglin")];

        merge_entity_records(
            &mut data,
            false,
            vec![record(Some(Uuid::from_u128(2)), "minecraft:zombie")],
        );

        assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
    }

    #[test]
    fn merge_entity_records_replaces_a_same_uuid_record_of_a_dormant_chunk() {
        let shared = Uuid::from_u128(1);
        let mut data = vec![
            record(Some(shared), "minecraft:piglin"),
            record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
        ];

        merge_entity_records(
            &mut data,
            false,
            vec![record(Some(shared), "minecraft:hoglin")],
        );

        assert_eq!(ids(&data), ["minecraft:zombie", "minecraft:hoglin"]);
        assert_eq!(
            data.iter()
                .filter(|r| r.get_uuid("UUID") == Some(shared))
                .count(),
            1
        );
    }

    #[test]
    fn merge_entity_records_never_matches_a_record_without_a_uuid() {
        let mut data = vec![record(None, "minecraft:piglin")];

        merge_entity_records(&mut data, false, vec![record(None, "minecraft:zombie")]);

        assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
    }

    #[test]
    fn merge_entity_records_is_idempotent_on_a_dormant_chunk() {
        let uuid = Uuid::from_u128(1);
        let mut data = Vec::new();

        for _ in 0..3 {
            merge_entity_records(
                &mut data,
                false,
                vec![record(Some(uuid), "minecraft:piglin")],
            );
        }

        assert_eq!(ids(&data), ["minecraft:piglin"]);
    }

    #[test]
    fn a_shapeless_block_never_stops_a_ray() {
        // The ray always starts inside a block, usually air, and that block must not
        // count as a hit or every raycast would stop where it began.
        let pos = BlockPos::new(10, 64, 10);
        let from = pumpkin_util::math::vector3::Vector3::new(10.5, 64.5, 10.5);
        let to = pumpkin_util::math::vector3::Vector3::new(20.5, 64.5, 10.5);

        assert!(
            super::World::clip_outline_shapes(Block::AIR.default_state, &pos, from, to).is_none()
        );
        assert!(
            super::World::clip_outline_shapes(Block::STONE.default_state, &pos, from, to).is_some()
        );
    }

    #[test]
    fn bedrock_block_breaking_rate_uses_progress_per_tick() {
        assert_eq!(bedrock_block_breaking_rate(0.0), 0);
        assert_eq!(bedrock_block_breaking_rate(1.0 / 30.0), 2_184);
        assert_eq!(bedrock_block_breaking_rate(1.0), 65_535);
    }

    #[test]
    fn bedrock_double_chest_block_actor_identifies_pair_and_lead() {
        let position = BlockPos::new(5, 64, 7);
        let properties = ChestLikeProperties {
            facing: HorizontalFacing::North,
            r#type: ChestType::Right,
            waterlogged: false,
        };
        let actor =
            bedrock_chest_block_actor(properties.to_state_id(&Block::CHEST), position).unwrap();

        assert_eq!(actor.get_int("pairx"), Some(4));
        assert_eq!(actor.get_int("pairz"), Some(7));
        assert_eq!(actor.get_bool("pairlead"), Some(true));
    }

    #[test]
    fn game_rules_registry() {
        use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};

        let mut registry = GameRuleRegistry::default();
        match registry.get(&GameRule::KeepInventory) {
            GameRuleValue::Bool(v) => assert!(!v),
            GameRuleValue::Int(_) => panic!("expected bool"),
        }

        match registry.get_mut(&GameRule::KeepInventory) {
            GameRuleValue::Bool(v) => *v = true,
            GameRuleValue::Int(_) => panic!("expected bool"),
        }

        match registry.get(&GameRule::KeepInventory) {
            GameRuleValue::Bool(v) => assert!(v),
            GameRuleValue::Int(_) => panic!("expected bool"),
        }

        match registry.get(&GameRule::RandomTickSpeed) {
            GameRuleValue::Int(v) => assert_eq!(*v, 3),
            GameRuleValue::Bool(_) => panic!("expected int"),
        }

        match registry.get_mut(&GameRule::RandomTickSpeed) {
            GameRuleValue::Int(v) => *v = 20,
            GameRuleValue::Bool(_) => panic!("expected int"),
        }

        match registry.get(&GameRule::RandomTickSpeed) {
            GameRuleValue::Int(v) => assert_eq!(*v, 20),
            GameRuleValue::Bool(_) => panic!("expected int"),
        }
    }

    #[tokio::test]
    async fn listener_collision_changes_in_ticking_chunks_invalidate_nearby_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity,
            ai::{
                pathfinder::{Navigator, node::Node, path::Path},
                test_support::world,
            },
            passive::cow::CowEntity,
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 21;
        let chunk = Vector2::new(0, 0);
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 0));
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        cow.mob_entity.set_no_ai(true);
        let mut route = Path::new(
            vec![
                Node::new(BlockPos::new(0, 64, 0)),
                Node::new(BlockPos::new(4, 64, 0)),
                Node::new(BlockPos::new(8, 64, 0)),
            ],
            BlockPos::new(8, 64, 0),
            true,
        );
        route.set_next_node_index(1);
        {
            let mut nav = cow
                .mob_entity
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *nav = Navigator::flying();
            nav.move_to_path(Some(route), 1.0, &cow.mob_entity.living_entity)
        };
        world.entities.store(Arc::new(vec![cow.clone()]));
        let next_node_index = || {
            cow.mob_entity
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_path()
                .map(Path::get_next_node_index)
        };
        let near = BlockPos::new(4, 64, 0);
        let flags = BlockFlags::NOTIFY_LISTENERS
            | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
            | BlockFlags::UPDATE_KNOWN_SHAPE;
        world.set_block_state(&near, Block::STONE.default_state.id, flags);
        assert_eq!(next_node_index(), Some(1));
        world
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(chunk);
        world.update_active_chunks();
        world.set_block_state(&near, Block::DIRT.default_state.id, flags);
        world.set_block_state(
            &near,
            Block::AIR.default_state.id,
            flags & !BlockFlags::NOTIFY_LISTENERS,
        );
        world.set_block_state(
            &BlockPos::new(15, 64, 0),
            Block::STONE.default_state.id,
            flags,
        );
        assert_eq!(next_node_index(), Some(1));
        world.set_block_state(&near, Block::STONE.default_state.id, flags);
        let index = next_node_index();
        world.level.shutdown().await;
        assert_eq!(index, Some(0));
        assert!(cow.mob_entity.is_no_ai());
        Ok(())
    }

    #[tokio::test]
    async fn unwatched_worldgen_entity_survives_unload() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(352.5, 64.0, -43.5),
            &EntityType::COW,
        ));
        let pos = cow.get_entity().chunk_pos.load();
        let uuid = cow.get_entity().entity_uuid;
        world.spawn_entity_non_save(cow);
        *world.active_chunks.write().map_err(|_| "active chunks")? =
            std::sync::Arc::new(std::iter::once(pos).collect());
        assert!(world.entity_chunks_to_clean().is_empty());
        world.remove_entities_in_chunks([pos]).await;
        assert_eq!(world.entities.load().len(), 1);
        *world.active_chunks.write().map_err(|_| "active chunks")? = std::sync::Arc::default();

        let chunks = world.entity_chunks_to_clean();
        world.remove_entities_in_chunks(&chunks).await;
        world.level.clean_entity_chunks(&chunks);
        assert!(world.entities.load().is_empty());
        world.level.shutdown().await;

        let reopened = test_world(&folder);
        let chunk = reopened.level.get_entity_chunk(pos).await;
        let loaded = reopened.activate_entity_chunk(&chunk).unwrap_or_default();
        assert!(matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == uuid));
        reopened.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn watching_during_entity_unload_restores_mobs_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let pos = cow.get_entity().chunk_pos.load();
        let uuid = cow.get_entity().entity_uuid;
        world.spawn_entity_non_save(cow);

        let save = world.dimension_data_save_lock.lock().await;
        let mut unload = std::pin::pin!(world.remove_entities_in_chunks([pos]));
        assert!(futures::poll!(&mut unload).is_pending());
        assert!(
            world
                .entities
                .load()
                .iter()
                .any(|e| e.get_entity().entity_uuid == uuid)
        );
        drop(save);

        // Pause the unload at the first read of the uncached entity chunk.
        assert!(futures::poll!(&mut unload).is_pending());
        world.level.mark_chunks_as_newly_watched(&[pos]);
        world.level.spawn_entity_generation(pos);
        let chunk = world
            .level
            .get_entity_chunk_sync(&pos)
            .ok_or("missing chunk")?;
        world.activate_entity_chunk(&chunk);
        unload.await;

        assert!(
            matches!(&world.entities.load()[..], [entity] if entity.get_entity().entity_uuid == uuid)
        );
        assert!(world.activate_entity_chunk(&chunk).is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn repeated_entity_unload_preserves_saved_records()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let pos = Vector2::new(0, 0);
        world.level.mark_chunks_as_newly_watched(&[pos]);
        let chunk = world.level.get_entity_chunk(pos).await;
        assert!(world.activate_entity_chunk(&chunk).is_some());
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        let uuid = cow.get_entity().entity_uuid;
        world.entities.store(Arc::new(vec![cow]));

        let unwatched = world.level.mark_chunks_as_not_watched([pos]);
        assert_eq!(unwatched, [pos]);
        world.remove_entities_in_chunks(&unwatched).await;
        world.level.clean_entity_chunks(&unwatched);

        // The writer cannot evict the chunk before this synchronous sweep.
        let cached = world.level.clean_memory();
        assert!(cached.contains(&pos));
        world.remove_entities_in_chunks(&cached).await;
        world.level.clean_entity_chunks(&cached);
        world.level.shutdown().await;

        let reopened = test_world(&folder);
        let saved = reopened.level.get_entity_chunk(pos).await;
        let preserved = {
            let records = saved
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            matches!(&records[..], [record] if record.get_uuid("UUID") == Some(uuid))
        };
        reopened.level.shutdown().await;

        assert!(preserved);
        Ok(())
    }

    #[tokio::test]
    async fn removal_clears_brain_memories_after_unload_serialization()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, RemovalReason,
            ai::{
                brain::memory::{GlobalPos, types},
                test_support::world,
            },
            passive::cow::CowEntity,
        };
        use pumpkin_data::{dimension::Dimension, entity::EntityType};
        use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
        use std::sync::Arc;
        for unload in [false, true] {
            let folder = tempfile::tempdir()?;
            let world = world(&folder);
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::COW,
            ));
            cow.mob_entity.with_brain(cow.as_ref(), |brain| {
                brain.register_memory(types::HOME.id());
                brain.set(
                    types::HOME,
                    GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(3, 64, 4)),
                );
            });
            world.entities.store(Arc::new(vec![cow.clone()]));
            if unload {
                world.remove_entities_in_chunks([Vector2::new(0, 0)]).await;
                let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
                let saved_home = {
                    let records = chunk
                        .data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    records
                        .first()
                        .and_then(|record| record.get_compound("Brain"))
                        .and_then(|brain| brain.get_compound("memories"))
                        .is_some_and(|memories| memories.get(types::HOME.id().name()).is_some())
                };
                assert!(saved_home);
                assert!(
                    cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk)
                );
                cow.get_entity().remove();
                assert!(
                    cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk)
                );
            } else {
                cow.get_entity().remove();
            }
            let retained_memory = cow.mob_entity.with_brain(cow.as_ref(), |brain| {
                brain.has_memory_value(types::HOME.id())
            });
            assert!(!retained_memory);
            assert!(cow.get_entity().is_removed());
            assert!(world.get_entity_by_id(cow.get_entity().entity_id).is_none());
            world.level.shutdown().await;
        }
        Ok(())
    }
    #[tokio::test]
    async fn removing_a_wither_clears_its_bossbar_registration_without_dropping_loot()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            Entity, EntityBase, ai::test_support::world, boss::wither::WitherEntity,
        };
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;
        use std::sync::Arc;
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let wither = WitherEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::WITHER,
        ));
        wither
            .bossbar_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(std::sync::Weak::new());
        world.entities.store(Arc::new(vec![wither.clone()]));
        wither.get_entity().remove();
        let empty = wither
            .bossbar_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let no_entities = world.entities.load().is_empty();
        world.level.shutdown().await;
        assert!(empty);
        assert!(no_entities);
        Ok(())
    }

    #[test]
    fn natural_spawn_cap_uses_fixed_eight_chunk_radius() {
        assert_eq!(
            natural_spawn_chunk_count([Vector2::new(0, 0)].into_iter()),
            289
        );
        assert_eq!(
            natural_spawn_chunk_count([Vector2::new(0, 0), Vector2::new(1, 0)].into_iter()),
            306
        );
    }

    #[test]
    fn natural_spawn_chunk_cache_invalidates_when_players_move() {
        let mut cache = NaturalSpawnChunkCache::default();
        assert_eq!(cache.count(vec![Vector2::new(0, 0)]), 289);
        assert_eq!(
            cache.count(vec![Vector2::new(0, 0), Vector2::new(1, 0)]),
            306
        );
        assert_eq!(cache.count(vec![Vector2::new(1, 0)]), 289);
    }

    #[tokio::test]
    async fn passive_cadence_selects_persistent_categories_by_world_age()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::world::natural_spawner::SpawnState;
        use pumpkin_data::entity::MobCategory;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let mut state = SpawnState::empty();
        state.set_spawnable_chunk_count(289);

        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .load_from(400, 1);
        let categories = spawn_list_for_tick(&world, &state, true, false);
        assert!(
            !categories
                .iter()
                .any(|category| category.id == MobCategory::CREATURE.id)
        );

        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .load_from(1, 400);
        let categories = spawn_list_for_tick(&world, &state, true, false);
        assert!(
            categories
                .iter()
                .any(|category| category.id == MobCategory::CREATURE.id)
        );

        world.level.shutdown().await;
        Ok(())
    }

    async fn wait_until(
        timeout: std::time::Duration,
        mut condition: impl FnMut() -> bool,
    ) -> Result<(), &'static str> {
        let deadline = std::time::Instant::now() + timeout;
        while !condition() {
            if std::time::Instant::now() >= deadline {
                return Err("timed out waiting for chunk operation");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Ok(())
    }

    fn set_test_ticket(world: &super::World, chunk_pos: Vector2<i32>, add: bool) {
        use pumpkin_world::chunk_system::ChunkLoading;

        let mut loading = world
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if add {
            loading.add_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
        } else {
            loading.remove_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
        }
        loading.send_change();
    }

    struct PausedSnapshot {
        value: std::sync::atomic::AtomicI32,
        captured: std::sync::mpsc::Sender<()>,
        resume: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl crate::block::entities::BlockEntity for PausedSnapshot {
        fn write_nbt(&self, nbt: &mut NbtCompound) {
            let value = self.value.load(std::sync::atomic::Ordering::Relaxed);
            let resume = self.resume.lock().unwrap().take();
            if let Some(resume) = resume {
                self.captured.send(()).unwrap();
                resume
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            }
            nbt.put_int("value", value);
        }

        fn from_nbt(_: &NbtCompound, _: BlockPos) -> Self {
            panic!("the snapshot fixture is never loaded")
        }

        fn resource_location(&self) -> &'static str {
            crate::block::entities::chest::ChestBlockEntity::ID
        }

        fn get_position(&self) -> BlockPos {
            BlockPos::new(1, 64, 1)
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[tokio::test]
    async fn stale_block_entity_snapshot_cannot_undo_a_save_or_removal()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::BlockEntity;
        use pumpkin_world::level::ChunkSaveHook;
        use std::{
            sync::{Arc, Mutex, atomic::AtomicI32, atomic::Ordering::Relaxed, mpsc},
            time::Duration,
        };

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(1, 64, 1);
        let chunk = load_test_chunk(&world, pos);
        let (captured_tx, captured_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let entity = Arc::new(PausedSnapshot {
            value: AtomicI32::new(1),
            captured: captured_tx,
            resume: Mutex::new(None),
        });
        let entities: [Arc<dyn BlockEntity>; 1] = [entity.clone()];
        chunk.set_block_absolute_y(1, 64, 1, Block::CHEST.default_state.id);
        world.add_block_entity(entity.clone());
        *entity.resume.lock().unwrap() = Some(resume_rx);
        std::thread::scope(|scope| {
            scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
            captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            entity.value.store(2, Relaxed);
            world.write_block_entities_to_chunk(&chunk, &entities);
            resume_tx.send(()).unwrap();
        });
        assert_eq!(
            pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
            Some(2)
        );

        let (resume_tx, resume_rx) = mpsc::channel();
        *entity.resume.lock().unwrap() = Some(resume_rx);
        std::thread::scope(|scope| {
            scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
            captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            world.remove_block_entity(&pos);
            resume_tx.send(()).unwrap();
        });
        assert!(pending_record(&chunk, pos).is_none());
        assert!(world.get_existing_block_entity(&pos).is_none());

        // Rollback reinstalls the exact same Arc. A snapshot taken before the
        // clear must retry even though the owner still matches.
        world.add_block_entity(entity.clone());
        let (resume_tx, resume_rx) = mpsc::channel();
        *entity.resume.lock().unwrap() = Some(resume_rx);
        std::thread::scope(|scope| {
            scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
            captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            entity.value.store(7, Relaxed);
            let state = Block::CHEST.default_state.id;
            assert!(!world.clear_summon_blocks(&[(pos, state), (pos.east(), state)]));
            resume_tx.send(()).unwrap();
        });
        assert_eq!(
            pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
            Some(7)
        );

        // A snapshot can retain the chunk after the scheduler unpublishes it.
        chunk.mark_dirty(true);
        let (resume_tx, resume_rx) = mpsc::channel();
        *entity.resume.lock().unwrap() = Some(resume_rx);
        std::thread::scope(|scope| {
            scope.spawn(|| world.before_chunk_save(&chunk, false));
            captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            entity.value.store(3, Relaxed);
            world
                .level
                .loaded_chunks
                .remove(&pos.chunk_position())
                .unwrap();
            world.before_chunk_save(&chunk, true);
            assert!(world.get_live_block_entity(&pos).is_none());
            entity.value.store(4, Relaxed);
            resume_tx.send(()).unwrap();
        });
        assert_eq!(
            pending_record(&chunk, pos).and_then(|tag| tag.get_int("value")),
            Some(3)
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn block_entity_save_refreshes_hopper_and_spawner_countdowns()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{
            hopper::HopperBlockEntity, mob_spawner::MobSpawnerBlockEntity,
        };
        use pumpkin_world::chunk::ChunkData;
        use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), chunk.clone());

        let hopper_pos = BlockPos::new(1, 64, 1);
        let hopper = Arc::new(HopperBlockEntity::new(hopper_pos));
        hopper.cooldown_time.store(8, Relaxed);
        chunk.set_block_absolute_y(1, 64, 1, Block::HOPPER.default_state.id);
        world.add_block_entity(hopper.clone());

        let spawner_pos = BlockPos::new(2, 64, 1);
        let spawner = Arc::new(MobSpawnerBlockEntity::new(spawner_pos, None));
        spawner.delay.store(200, Relaxed);
        chunk.set_block_absolute_y(2, 64, 1, Block::SPAWNER.default_state.id);
        world.add_block_entity(spawner.clone());

        world.sync_block_entities_to_chunk(&chunk, false);
        chunk.mark_dirty(false);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert!(!chunk.is_dirty(), "unchanged countdowns should stay clean");

        hopper.cooldown_time.store(7, Relaxed);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert_eq!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&hopper_pos)
                .and_then(|nbt| nbt.get_int("TransferCooldown")),
            Some(7)
        );
        chunk.mark_dirty(false);

        spawner.delay.store(100, Relaxed);
        world.sync_block_entities_to_chunk(&chunk, true);
        assert_eq!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&spawner_pos)
                .and_then(|nbt| nbt.get_short("Delay")),
            Some(100)
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn block_entity_save_refreshes_moving_block_progress()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::piston::PistonBlockEntity;
        use pumpkin_data::{Block, BlockDirection};
        use pumpkin_world::chunk::ChunkData;
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), chunk.clone());

        let pos = BlockPos::new(1, 64, 1);
        chunk.set_block_absolute_y(1, 64, 1, Block::MOVING_PISTON.default_state.id);
        let moving = Arc::new(PistonBlockEntity::new(
            pos,
            Block::STONE.default_state,
            BlockDirection::Up,
            true,
            false,
        ));
        world.add_block_entity(moving.clone());

        world.sync_block_entities_to_chunk(&chunk, false);
        chunk.mark_dirty(false);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert!(!chunk.is_dirty(), "unchanged progress should stay clean");

        moving.last_progress.store(0.5);
        world.sync_block_entities_to_chunk(&chunk, true);
        assert_eq!(
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&pos)
                .and_then(|nbt| nbt.get_float("progress")),
            Some(0.5)
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn block_entity_save_refreshes_changed_timers_and_custom_data()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{
            BlockEntity, furnace::FurnaceBlockEntity,
            furnace_like_block_entity::CookingBlockEntityBase, jukebox::JukeboxBlockEntity,
        };
        use pumpkin_data::{
            Block, block_properties::JukeboxLikeProperties, item::Item, item_stack::ItemStack,
        };
        use pumpkin_inventory::Inventory;
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk_pos = Vector2::new(0, 0);
        let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());

        let furnace_pos = BlockPos::new(1, 64, 1);
        let furnace = Arc::new(FurnaceBlockEntity::new(furnace_pos));
        furnace.set_stack(0, ItemStack::new(1, &Item::RAW_IRON));
        furnace.set_lit_time_remaining(30);
        chunk.set_block_absolute_y(1, 64, 1, Block::FURNACE.default_state.id);
        world.add_block_entity(furnace.clone());

        let jukebox_pos = BlockPos::new(2, 64, 1);
        let mut playing = NbtCompound::new();
        let disc = ItemStack::new(1, &Item::MUSIC_DISC_13)
            .to_nbt()
            .ok_or("missing disc NBT")?;
        playing.put("RecordItem", disc);
        playing.put_long("ticks_since_song_started", 1);
        let jukebox = Arc::new(JukeboxBlockEntity::from_nbt(&playing, jukebox_pos));
        let mut jukebox_props = JukeboxLikeProperties::default(&Block::JUKEBOX);
        jukebox_props.has_record = true;
        chunk.set_block_absolute_y(2, 64, 1, jukebox_props.to_state_id(&Block::JUKEBOX));
        world.add_block_entity(jukebox.clone());

        world.sync_block_entities_to_chunk(&chunk, false);
        chunk.mark_dirty(false);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert!(!chunk.is_dirty(), "unchanged entities should stay clean");

        let saved = |pos: BlockPos| {
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&pos)
                .cloned()
                .ok_or("missing saved block entity")
        };

        furnace.tick(&world);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert_eq!(
            saved(furnace_pos)?.get_short("lit_time_remaining"),
            Some(29)
        );
        assert_eq!(saved(furnace_pos)?.get_short("cooking_time_spent"), Some(1));
        chunk.mark_dirty(false);

        jukebox.tick(&world);
        world.sync_block_entities_to_chunk(&chunk, false);
        assert_eq!(
            saved(jukebox_pos)?.get_long("ticks_since_song_started"),
            Some(2)
        );
        chunk.mark_dirty(false);

        world.set_block_entity_custom_data(&furnace_pos, "test", "value", NbtTag::Int(42));
        world.sync_block_entities_to_chunk(&chunk, false);
        assert_eq!(
            saved(furnace_pos)?
                .get_compound("PumpkinCustomData")
                .and_then(|data| data.get_compound("test"))
                .and_then(|data| data.get_int("value")),
            Some(42)
        );
        chunk.mark_dirty(false);

        world.remove_block_entity_custom_data(&furnace_pos, "test", "value");
        world.sync_block_entities_to_chunk(&chunk, true);
        assert!(
            saved(furnace_pos)?
                .get_compound("PumpkinCustomData")
                .is_none()
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn chest_items_survive_chunk_unload_after_clean_save()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use std::sync::{Arc, atomic::Ordering};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        let chunk_pos = Vector2::new(0, 0);
        let chest_pos = BlockPos::new(2, 64, 3);

        set_test_ticket(&world, chunk_pos, true);
        world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        world.set_block_state(
            &chest_pos,
            Block::CHEST.default_state.id,
            BlockFlags::empty(),
        );
        let chest = Arc::new(ChestBlockEntity::new(chest_pos));
        world.add_block_entity(chest.clone());

        // Persist the initial empty chest so `chunk.is_dirty()` becomes false.
        world.save().await?;
        wait_until(std::time::Duration::from_secs(5), || {
            world
                .level
                .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                .unwrap_or(false)
        })
        .await?;

        // Modify chest inventory without changing any block state.
        chest.set_stack(0, ItemStack::new(12, &Item::DIAMOND));
        assert!(chest.is_dirty());

        // Drop the ticket and let the chunk scheduler unload the chunk directly.
        set_test_ticket(&world, chunk_pos, false);
        world.level.should_unload.store(true, Ordering::Relaxed);
        world.level.level_channel.notify();
        wait_until(std::time::Duration::from_secs(5), || {
            !world.level.is_chunk_loaded(&chunk_pos)
                && !world.block_entities.contains_key(&chunk_pos)
        })
        .await?;
        server.shutdown().await;

        let reopened = crate::entity::ai::test_support::server(&folder).await?;
        let world2 = reopened
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing reopened overworld")?;
        world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
        let loaded_chest = world2
            .get_block_entity(&chest_pos)
            .and_then(BlockEntity::get_inventory)
            .ok_or("missing reopened chest block entity")?;
        let stack = loaded_chest.get_stack(0);
        assert_eq!(stack.item.id, Item::DIAMOND.id);
        assert_eq!(stack.item_count, 12);

        reopened.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dragon_fight_periodic_autosave() -> Result<(), Box<dyn std::error::Error>> {
        use super::dragon_fight::SAVE_FILE;
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::world_info::data_files::{minecraft_data_dir, read_saved_data};

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_END);
        world
            .dragon_fight
            .as_ref()
            .ok_or("missing fight")?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .previously_killed = true;
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = world.level.autosave_ticks as i64 - 1;
        world.tick_environment();

        let end = &world.level.level_folder.dim_folder;
        let path = minecraft_data_dir(end).join(SAVE_FILE);
        wait_until(std::time::Duration::from_secs(5), || path.exists()).await?;
        let saved = read_saved_data(end, SAVE_FILE)?.ok_or("missing fight save")?;
        assert_eq!(saved.get_bool("previously_killed"), Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn chest_items_persist_on_autosave_when_only_chest_modified()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use std::sync::{Arc, atomic::Ordering};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        let chunk_pos = Vector2::new(0, 0);
        let chest_pos = BlockPos::new(1, 64, 1);

        set_test_ticket(&world, chunk_pos, true);
        world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        world.set_block_state(
            &chest_pos,
            Block::CHEST.default_state.id,
            BlockFlags::empty(),
        );
        let chest = Arc::new(ChestBlockEntity::new(chest_pos));
        world.add_block_entity(chest.clone());
        world.save().await?;
        wait_until(std::time::Duration::from_secs(5), || {
            world
                .level
                .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                .unwrap_or(false)
        })
        .await?;

        chest.set_stack(2, ItemStack::new(7, &Item::EMERALD));
        assert!(chest.is_dirty());

        // Trigger the periodic autosave flag without calling `World::save()`.
        world.level.should_save.store(true, Ordering::Relaxed);
        world.level.level_channel.notify();
        wait_until(std::time::Duration::from_secs(5), || {
            !chest.is_dirty()
                && world
                    .level
                    .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                    .unwrap_or(false)
        })
        .await?;

        // Detach the save hook so shutdown cannot mask a failed autosave.
        world.level.chunk_save_hook.store(Arc::new(None));
        world.block_entities.clear();
        server.shutdown().await;

        let reopened = crate::entity::ai::test_support::server(&folder).await?;
        let world2 = reopened
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing reopened overworld")?;
        world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
        let loaded_chest = world2
            .get_block_entity(&chest_pos)
            .and_then(BlockEntity::get_inventory)
            .ok_or("missing autosaved chest block entity")?;
        let stack = loaded_chest.get_stack(2);
        assert_eq!(stack.item.id, Item::EMERALD.id);
        assert_eq!(stack.item_count, 7);

        reopened.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_disconnect_releases_tickets_and_persists_chest_on_unload()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::chest::ChestBlockEntity;
        use pumpkin_data::{item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use std::sync::{Arc, atomic::Ordering};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        let (player, _peer) =
            crate::entity::ai::test_support::java_sound_recipient(&server, &world, "chest_tester")?;

        let chunk_pos = Vector2::new(0, 0);
        let chest_pos = BlockPos::new(0, 64, 0);
        super::chunker::update_position(&player);
        wait_until(std::time::Duration::from_secs(5), || {
            world.level.is_chunk_watched(&chunk_pos)
        })
        .await?;
        world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        world.set_block_state(
            &chest_pos,
            Block::CHEST.default_state.id,
            BlockFlags::empty(),
        );
        let chest = Arc::new(ChestBlockEntity::new(chest_pos));
        world.add_block_entity(chest.clone());
        world.save().await?;
        wait_until(std::time::Duration::from_secs(5), || {
            world
                .level
                .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                .unwrap_or(false)
        })
        .await?;

        chest.set_stack(4, ItemStack::new(5, &Item::NETHERITE_INGOT));

        player.remove().await;
        assert!(!world.level.is_chunk_retained(&chunk_pos));

        world.level.should_unload.store(true, Ordering::Relaxed);
        world.level.level_channel.notify();
        wait_until(std::time::Duration::from_secs(5), || {
            !world.level.is_chunk_loaded(&chunk_pos)
                && !world.block_entities.contains_key(&chunk_pos)
        })
        .await?;

        world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
        let loaded_chest = world
            .get_block_entity(&chest_pos)
            .and_then(crate::block::entities::BlockEntity::get_inventory)
            .ok_or("missing chest after disconnect unload")?;
        let stack = loaded_chest.get_stack(4);
        assert_eq!(stack.item.id, Item::NETHERITE_INGOT.id);
        assert_eq!(stack.item_count, 5);

        for w in server.worlds.load().iter() {
            w.shutdown().await?;
        }
        Ok(())
    }
}
