//! Runs the worlds, player connections, and services shared by one server.
//!
//! The [ticker] sets the pace of the game. Before the worlds tick,
//! the server runs datapack functions and dispatches scheduled plugin work.
//! It then starts the world ticks together so a world waiting for a region
//! can let another world make progress.
//!
//! Freezing the game stops ordinary world simulation. Players still need
//! to send input and receive updates, so the server waits for outstanding
//! regional turns to finish before processing players on their own.

use crate::block::registry::BlockRegistry;
use crate::command::commands::default_dispatcher;
use crate::command::commands::defaultgamemode::DefaultGamemode;
use crate::data::VanillaData;
use crate::data::datapack::DatapackManager;
use crate::data::player_server::ServerPlayerData;
use crate::entity::NBTStorage;
use crate::entity::player::CustomScoreboard;
use crate::entity::player::simulated_player::SimulatedPlayer;
use crate::item::registry::ItemRegistry;
use crate::net::authentication::fetch_mojang_public_keys;
use crate::net::{ClientPlatform, DisconnectReason, EncryptionError, GameProfile, PlayerConfig};
use crate::plugin::PluginManager;
use crate::plugin::loader::PluginLoader;
use crate::plugin::player::player_login::PlayerLoginEvent;
use crate::plugin::server::server_broadcast::ServerBroadcastEvent;
use crate::server::tick_rate_manager::ServerTickRateManager;
use crate::world::WorldPortal;
use crate::world::custom_bossbar::CustomBossbars;
use crate::world::scoreboard::Scoreboard;
use crate::{
    command::node::dispatcher::CommandDispatcher, entity::player::Player, world::World,
    world::map::MapManager,
};
use arc_swap::ArcSwap;
use connection_cache::{CachedBranding, CachedStatus};
use key_store::KeyStore;
use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::dimension::Dimension;
use pumpkin_scheduler::{CpuExecutor, CpuWorkClass};
use pumpkin_util::permission::PermissionManager;
use pumpkin_util::text::color::NamedColor;
use pumpkin_world::generation::generator::GeneratorInit;
use pumpkin_world::level::Level;
use pumpkin_world::world::WorldPortalExt;
use tracing::{debug, error, info, warn};

use pumpkin_protocol::java::client::login::CEncryptionRequest;
use pumpkin_protocol::java::client::play::{CChangeDifficulty, CTabList};
use pumpkin_protocol::{ClientPacket, java::client::config::CPluginMessage};
use pumpkin_util::Difficulty;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_world::world_info::anvil::{
    AnvilLevelInfo, LEVEL_DAT_BACKUP_FILE_NAME, LEVEL_DAT_FILE_NAME,
};
use pumpkin_world::world_info::{
    DataPacks, LevelData, WorldInfoError, WorldInfoReader, WorldInfoWriter,
};
use rand::seq::IndexedRandom;
use rsa::PublicKey as RsaPublicKey;
use std::fs;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32};
use std::{future::Future, sync::atomic::Ordering, time::Duration};
use tokio::sync::OnceCell;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub mod builtin_test_functions;
mod connection_cache;
pub(crate) mod debug_profiler;
pub mod enchantment;
mod key_store;
pub mod perf_profiler;
pub mod recipe;
pub mod scheduler;
pub mod seasonal_events;
pub mod server_test_manager;
pub mod session_key_exchange;
pub mod structure_editor;
mod test_environment;
pub mod tick_rate_manager;
pub mod ticker;

pub use pumpkin_gametest::{GameTestOutcome, GameTestOutcomeStatus, GameTestReporter};
pub use recipe::RecipeManager;
pub use server_test_manager::{GameTestBatchReport, GameTestRetryOptions, GameTestRunRequest};

use crate::data::advancement_data::AdvancementManager;

/// Holds the worlds and services belonging to one running server.
///
/// Each dimension has its own [`World`]. The server supplies the runtime
/// and worker pools shared by those worlds. During normal gameplay,
/// [`ticker::Ticker`] supplies the timing information
/// the worlds use to decide which regions can tick. [`Self::tick`] lets a
/// caller advance the server without imposing a regional deadline.
#[repr(C)]
pub struct Server {
    pub basic_config: BasicConfiguration,
    pub advanced_config: AdvancedConfiguration,
    pub telemetry_config: TelemetryConfig,
    /// Tracks active and completed player session durations for anonymous telemetry.
    pub telemetry_sessions: crate::telemetry::TelemetrySessionTracker,

    pub data: VanillaData,

    /// Plugin manager
    pub plugin_manager: Arc<PluginManager>,

    /// Permission manager for the server.
    pub permission_manager: Arc<PermissionManager>,

    /// Handles cryptographic keys for secure communication.
    key_store: OnceCell<Arc<KeyStore>>,
    /// Bedrock OIDC provider keys, fetched on startup for 1.26.10+ token validation.
    pub bedrock_oidc_keys: Arc<OnceCell<(String, pumpkin_auth::jwt::Jwks)>>,
    /// Cached Bedrock server private key (process-lifetime). Generated on first Bedrock login and reused.
    /// Manages server status information.
    listing: std::sync::Mutex<CachedStatus>,
    /// Saves server branding information.
    branding: CachedBranding,
    /// Saves and dispatches commands to appropriate handlers.
    pub command_dispatcher: ArcSwap<CommandDispatcher>,
    /// Block behaviour.
    pub block_registry: Arc<BlockRegistry>,
    /// Item behaviour.
    pub item_registry: Arc<ItemRegistry>,
    /// Manages multiple worlds within the server.
    pub worlds: ArcSwap<Vec<Arc<World>>>,
    /// Held from the loaded-world check until the new world is published.
    world_creation: std::sync::Mutex<()>,
    /// All the dimensions that exist on the server.
    pub dimensions: Vec<Dimension>,
    /// Assigns unique IDs to containers.
    container_id: AtomicU32,
    pub recipe_manager: Arc<recipe::RecipeManager>,
    pub datapack_manager: Arc<crate::data::datapack::DatapackManager>,
    game_test_state: server_test_manager::GameTestServerState,
    game_test_driver: server_test_manager::GameTestDriver,
    pub enchantment_manager: Arc<enchantment::EnchantmentManager>,
    /// Assigns unique IDs to maps.
    map_id: AtomicI32,
    /// Mojang's public keys, used for chat session signing
    /// Pulled from Mojang API on startup
    pub mojang_public_keys: ArcSwap<Vec<RsaPublicKey>>,
    /// The server's custom bossbars
    pub bossbars: std::sync::Mutex<CustomBossbars>,
    /// The scoreboard of the whole server. Every world holds this one.
    pub scoreboard: Arc<std::sync::Mutex<Scoreboard>>,
    /// Scoreboard recipients, whichever world holds them. A player that changes worlds is in
    /// neither world's list for a moment, and scoreboard packets must still reach it, as
    /// vanilla sends them to every player of its `PlayerList`.
    pub(crate) players: ArcSwap<Vec<Arc<Player>>>,
    /// Manages all maps on the server
    pub map_manager: MapManager,
    /// The default gamemode when a player joins the server (reset every restart)
    pub defaultgamemode: std::sync::Mutex<DefaultGamemode>,
    /// Manages player data storage
    pub player_data_storage: ServerPlayerData,
    /// Command storage for `/data` command
    pub command_storage:
        std::sync::Mutex<std::collections::HashMap<String, pumpkin_nbt::compound::NbtCompound>>,
    /// Global server stopwatches
    pub stopwatches: std::sync::Mutex<crate::world::stopwatches::Stopwatches>,
    /// Global server random sequences
    pub random_sequences: std::sync::Mutex<crate::world::random_sequences::RandomSequences>,
    // Manages player advancement
    pub advancement_manager: Arc<AdvancementManager>,
    // Whether the server whitelist is on or off
    pub white_list: AtomicBool,
    /// Manages the server's tick rate, freezing, and sprinting
    pub tick_rate_manager: Arc<ServerTickRateManager>,
    /// Stores the duration of the last 100 ticks for performance analysis
    pub tick_times_nanos: std::sync::Mutex<[i64; 100]>,
    /// Aggregated tick times for efficient rolling average calculation
    pub aggregated_tick_times_nanos: AtomicI64,
    /// Total number of ticks processed by the server
    pub tick_count: AtomicI32,
    /// Owns the server-wide tick profiling session used by `/debug`.
    pub(crate) debug_profiler: debug_profiler::DebugProfiler,
    /// The metrics recording session driven by `/perf`
    pub perf_profiler: perf_profiler::PerfProfiler,
    /// Random unique Server ID used by Bedrock Edition
    pub server_guid: u64,
    /// Player idle timeout in minutes (0 = disabled)
    pub player_idle_timeout: AtomicI32,
    /// Datapack functions waiting for the tick requested by `/schedule`.
    pub scheduled_functions: Arc<crate::server::scheduler::ScheduledFunctionQueue>,
    tasks: TaskTracker,
    pub runtime: tokio::runtime::Handle,
    /// Runs world and entity simulation on the simulation worker pool.
    pub simulation_executor: Arc<CpuExecutor>,
    /// Runs cryptographic and compression jobs.
    pub compute_executor: Arc<CpuExecutor>,
    pub management_hub: Arc<crate::net::management::hub::ManagementHub>,
    /// Cancelled when this server should stop. A child of [`crate::STOP_INTERRUPT`], so a
    /// process-wide stop reaches it, while an integrated server can stop without ending the
    /// process.
    pub stop_token: CancellationToken,
    /// Set once shutdown closes admission, so the shutdown kick pass sees every admitted player.
    admission_closed: std::sync::RwLock<bool>,
    /// Stores the latest available Pumpkin release if the startup update checker found a newer version.
    pub available_update: std::sync::OnceLock<crate::update_checker::GitHubRelease>,

    // world stuff which maybe should be put into a struct
    pub level_info: Arc<ArcSwap<LevelData>>,
    world_info_writer: Arc<dyn WorldInfoWriter>,
}

impl Server {
    #[expect(clippy::too_many_lines)]
    pub async fn new(
        basic_config: BasicConfiguration,
        advanced_config: AdvancedConfiguration,
        telemetry_config: TelemetryConfig,
        vanilla_data: VanillaData,
        plugin_loaders: Vec<Arc<dyn PluginLoader>>,
    ) -> Result<Arc<Self>, WorldInfoError> {
        let permission_manager = Arc::new(PermissionManager::new());
        // First register the default commands. After that, plugins can put in their own.
        let command_dispatcher = ArcSwap::from_pointee(default_dispatcher(
            &permission_manager,
            &advanced_config.commands,
        ));

        crate::command::set_broadcast_console_to_ops(
            advanced_config.commands.broadcast_console_to_ops,
        );

        let world_path = basic_config.get_world_path();

        let block_registry = super::block::registry::default_registry();

        let level_info = match AnvilLevelInfo.read_world_info(&world_path) {
            Ok(mut level_info) => {
                DatapackManager::configure_world_packs(&world_path, &mut level_info, false);
                let dat_path = world_path.join(LEVEL_DAT_FILE_NAME);
                if dat_path.exists() {
                    let backup_path = world_path.join(LEVEL_DAT_BACKUP_FILE_NAME);
                    if let Err(err) = fs::copy(&dat_path, &backup_path) {
                        warn!("Failed to create backup {LEVEL_DAT_BACKUP_FILE_NAME}: {err}");
                    }
                }
                level_info
            }
            Err(WorldInfoError::InfoNotFound) => {
                warn!(
                    "No {LEVEL_DAT_FILE_NAME} in {}, creating a new world with seed {}",
                    world_path.display(),
                    basic_config.seed.0 as i64
                );
                let overworld_gen = pumpkin_world::generation::generator::VanillaGenerator::new(
                    basic_config.seed,
                    Dimension::OVERWORLD,
                );
                let mut default_data =
                    LevelData::from_world_generator(basic_config.seed, &overworld_gen);
                if basic_config.hardcore {
                    default_data.difficulty = Difficulty::Hard;
                    default_data.difficulty_locked = true;
                }
                default_data.data_packs = DataPacks {
                    enabled: basic_config.initial_enabled_packs.clone(),
                    disabled: basic_config.initial_disabled_packs.clone(),
                };
                DatapackManager::configure_world_packs(&world_path, &mut default_data, true);
                AnvilLevelInfo.write_world_info(&default_data, &world_path)?;
                default_data
            }
            Err(
                error @ (WorldInfoError::UnsupportedDataVersion(_)
                | WorldInfoError::UnsupportedLevelVersion(_)),
            ) => {
                error!("Failed to load world info!");
                error!("{error}");
                error!("Unsupported world version! See the logs for more info.");
                return Err(error);
            }
            Err(error) => {
                error!("Failed to load the world data in {}!", world_path.display());
                error!("{error}");
                error!(
                    "Refusing to continue: a default world would generate different terrain on top of the existing region files. Restore {LEVEL_DAT_FILE_NAME} from {LEVEL_DAT_BACKUP_FILE_NAME}, which also holds a copy of the world seed, or move the world folder aside to start a new world."
                );
                error!("Failed to load the world data! See the logs for more info.");
                return Err(error);
            }
        };

        let mut level_info = level_info;
        if basic_config.hardcore {
            level_info.difficulty = Difficulty::Hard;
            level_info.difficulty_locked = true;
            if let Err(err) = AnvilLevelInfo.write_world_info(&level_info, &world_path) {
                error!("Failed to persist hardcore difficulty fix: {err}");
            }
        }

        let seed = level_info.world_gen_settings.seed;
        let level_info = Arc::new(ArcSwap::new(Arc::new(level_info)));

        let listing = std::sync::Mutex::new(CachedStatus::new(
            &basic_config,
            &advanced_config.networking.java.motd,
            advanced_config.networking.java.max_players,
        ));
        let defaultgamemode = std::sync::Mutex::new(DefaultGamemode {
            gamemode: basic_config.default_gamemode,
        });
        let players_dir = world_path.join("players");
        let player_data_storage = ServerPlayerData::new(
            players_dir.join("data"),
            Duration::from_secs(advanced_config.player_data.save_player_cron_interval),
            advanced_config.player_data.save_player_data,
        );
        let advancement_manager = Arc::new(AdvancementManager::new(
            players_dir.clone(),
            advanced_config.advancement.enabled,
            advanced_config.advancement.save_advancements,
        ));
        let white_list = AtomicBool::new(basic_config.white_list);

        let tick_rate_manager = Arc::new(ServerTickRateManager::new(basic_config.tps));

        let dimensions = {
            let mut dimensions = vec![Dimension::OVERWORLD];
            if basic_config.allow_nether {
                dimensions.push(Dimension::THE_NETHER);
            }
            if basic_config.allow_end {
                dimensions.push(Dimension::THE_END);
            }
            dimensions
        };
        info!(
            "Enabled dimensions: {:?}",
            dimensions
                .iter()
                .map(|d| d.minecraft_name)
                .collect::<Vec<_>>()
        );

        let management_settings = Arc::new(crate::net::management::hub::ManagementSettings::new(
            &basic_config,
            &advanced_config,
            &advanced_config.networking.management,
        ));
        let management_hub = Arc::new(crate::net::management::hub::ManagementHub::new(
            management_settings,
        ));

        let simulation_executor = Arc::new(
            CpuExecutor::shared(CpuWorkClass::Simulation)
                .map_err(|err| WorldInfoError::IoError(std::io::Error::other(err)))?,
        );
        let compute_executor = Arc::new(
            CpuExecutor::shared(CpuWorkClass::Compute)
                .map_err(|err| WorldInfoError::IoError(std::io::Error::other(err)))?,
        );

        let plugin_manager = if advanced_config.world.region_tick_scheduler {
            PluginManager::new_for_regions(plugin_loaders)
        } else {
            PluginManager::new(plugin_loaders)
        };
        let server = Self {
            basic_config,
            advanced_config,
            telemetry_config,
            telemetry_sessions: crate::telemetry::TelemetrySessionTracker::default(),
            data: vanilla_data,
            plugin_manager: Arc::new(plugin_manager),
            permission_manager,
            container_id: 0.into(),
            recipe_manager: Arc::new(recipe::RecipeManager::new()),
            datapack_manager: Arc::new(crate::data::datapack::DatapackManager::new()),
            game_test_state: server_test_manager::GameTestServerState::default(),
            game_test_driver: server_test_manager::GameTestDriver::default(),
            enchantment_manager: Arc::new(enchantment::EnchantmentManager::new()),
            map_id: level_info.load().map_id.into(),
            worlds: ArcSwap::from_pointee(vec![]),
            world_creation: std::sync::Mutex::default(),
            dimensions,
            command_dispatcher,
            block_registry: block_registry.clone(),
            item_registry: super::item::items::default_registry(),
            key_store: OnceCell::new(),
            bedrock_oidc_keys: Arc::new(OnceCell::new()),
            listing,
            branding: CachedBranding::new(),
            bossbars: std::sync::Mutex::new(CustomBossbars::new()),
            scoreboard: Arc::default(),
            players: ArcSwap::default(),
            map_manager: MapManager::new(),
            defaultgamemode,
            player_data_storage,
            command_storage: std::sync::Mutex::new(std::collections::HashMap::new()),
            stopwatches: std::sync::Mutex::new(crate::world::stopwatches::Stopwatches::new()),
            random_sequences: std::sync::Mutex::new(
                crate::world::random_sequences::RandomSequences::new(),
            ),
            advancement_manager,
            white_list,
            tick_rate_manager,
            tick_times_nanos: std::sync::Mutex::new([0; 100]),
            aggregated_tick_times_nanos: AtomicI64::new(0),
            tick_count: AtomicI32::new(0),
            debug_profiler: debug_profiler::DebugProfiler::new(),
            perf_profiler: perf_profiler::PerfProfiler::default(),
            tasks: TaskTracker::new(),
            stop_token: crate::STOP_INTERRUPT.child_token(),
            admission_closed: std::sync::RwLock::new(false),
            runtime: tokio::runtime::Handle::current(),
            simulation_executor,
            compute_executor,
            scheduled_functions: Arc::new(crate::server::scheduler::ScheduledFunctionQueue::new()),
            server_guid: rand::random(),
            player_idle_timeout: AtomicI32::new(0),
            mojang_public_keys: ArcSwap::from_pointee(Vec::new()),
            world_info_writer: Arc::new(AnvilLevelInfo),
            level_info,
            management_hub,
            available_update: std::sync::OnceLock::new(),
        };
        let server = Arc::new(server);

        // Fetch / generate keys in background tasks to avoid blocking startup
        let server_clone = server.clone();
        server.spawn_task(async move {
            let key_store = Arc::new(KeyStore::new());
            let _ = server_clone.key_store.set(key_store);
        });

        if server.basic_config.allow_chat_reports {
            let server_clone = server.clone();
            server.spawn_task(async move {
                let auth_config = server_clone
                    .advanced_config
                    .networking
                    .java
                    .authentication
                    .clone();
                let keys = fetch_mojang_public_keys(&auth_config)
                    .await
                    .unwrap_or_else(|e| {
                        error!("Failed to fetch Mojang keys: {e}");
                        Vec::new()
                    });
                server_clone.mojang_public_keys.store(Arc::new(keys));
            });
        }

        if server.advanced_config.networking.bedrock.online_mode
            && server
                .advanced_config
                .networking
                .bedrock
                .authentication
                .enabled
        {
            let server_clone = server.clone();
            server.spawn_task(async move {
                let auth = server_clone
                    .advanced_config
                    .networking
                    .bedrock
                    .authentication
                    .clone();
                let keys = match pumpkin_auth::jwt::fetch_oidc_jwks(
                    auth.url.as_deref(),
                    auth.connect_timeout,
                    auth.read_timeout,
                )
                .await
                {
                    Ok(keys) => keys,
                    Err(error) => {
                        error!("Failed to fetch Bedrock OIDC keys: {error}");
                        (String::new(), pumpkin_auth::jwt::Jwks { keys: Vec::new() })
                    }
                };
                let _ = server_clone.bedrock_oidc_keys.set(keys);
            });
        }

        let level_data = server.level_info.load_full();
        let mut dimension_definitions = std::collections::HashMap::new();
        server.datapack_manager.load_all_with_dimensions(
            &world_path,
            &level_data.data_packs.enabled,
            &server.recipe_manager,
            Some(&mut dimension_definitions),
        );
        let dimensions = DatapackManager::resolve_dimensions(
            level_data.world_gen_settings.dimensions.clone(),
            dimension_definitions,
            &server.dimensions,
        )?;

        let mut worlds_vec = Vec::new();
        for dim in &server.dimensions {
            info!(
                "Loading {}",
                TextComponent::text(dim.minecraft_name.to_string())
                    .color_named(NamedColor::DarkGreen)
                    .to_pretty_console()
            );
            let config = Arc::new(server.advanced_config.world.clone());
            let dim = server
                .datapack_manager
                .with_dimension_type_attributes(dim.clone());
            let generator = dimensions
                .get(dim.minecraft_name)
                .map(|definition| &definition.generator);
            let level = Level::try_from_root_folder_with_generator(
                &config,
                world_path.clone(),
                seed,
                dim.clone(),
                generator,
            )
            .map_err(|err| match err {
                pumpkin_world::chunk::io::converter::ChunkConversionError::Read(
                    pumpkin_world::chunk::ChunkReadingError::ParsingError(
                        pumpkin_world::chunk::ChunkParsingError::UnsupportedDataVersion(version),
                    ),
                ) => WorldInfoError::UnsupportedDataVersion(version),
                other => WorldInfoError::DeserializationError(other.to_string()),
            })?;
            let world = Arc::new(World::load(
                level.clone(),
                server.level_info.clone(),
                dim,
                block_registry.clone(),
                Arc::downgrade(&server),
            ));
            let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
            level.world_portal.store(Arc::new(Some(portal)));
            world.attach_level_hooks();
            worlds_vec.push(world);
        }

        // TODO: Refactor startup to share the resolved Overworld generator with these callbacks
        // while keeping world publication after them. Until then, Nether and End callbacks can
        // see the saved generator's flatness when a datapack overrides the Overworld.
        for world in &worlds_vec {
            let mut world_init_event =
                crate::plugin::api::events::world::world_init::WorldInitEvent::new(world.clone());
            world_init_event = server.plugin_manager.fire(&server, world_init_event).await;

            let mut world_load_event =
                crate::plugin::api::events::world::world_load::WorldLoadEvent::new(world.clone());
            world_load_event = server.plugin_manager.fire(&server, world_load_event).await;
        }

        server.worlds.store(Arc::new(worlds_vec));

        info!("All worlds loaded successfully.");

        let source = crate::command::CommandSender::Console.into_source(&server);
        let _ = server
            .datapack_manager
            .execute_function(&server, &source, "#minecraft:load");

        Ok(server)
    }

    /// Spawns a task associated with this server. All tasks spawned with this method are awaited
    /// when the server stops. This means tasks should complete in a reasonable (no looping) amount of time.
    pub fn spawn_task<F>(&self, task: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn_on(task, &self.runtime)
    }

    pub fn get_world_from_dimension(&self, dimension: &Dimension) -> Arc<World> {
        let worlds = self.worlds.load();
        worlds
            .iter()
            .find(|w| w.dimension.minecraft_name == dimension.minecraft_name)
            .cloned()
            .or_else(|| worlds.first().cloned())
            .unwrap_or_else(|| {
                error!("No default world exists");
                std::process::exit(1);
            })
    }

    /// Returns the world holding the shared world spawn, falling back to the overworld.
    pub fn find_respawn_dimension(&self) -> Arc<World> {
        let level_info = self.level_info.load();
        self.worlds
            .load()
            .iter()
            .find(|w| w.dimension.minecraft_name == level_info.spawn_dimension)
            .cloned()
            .unwrap_or_else(|| self.get_world_from_dimension(&Dimension::OVERWORLD))
    }

    pub fn create_world(self: &Arc<Self>, name: String, dimension: Dimension) -> Arc<World> {
        self.create_world_with_seed(name, dimension, None)
    }

    pub fn create_world_with_seed(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed: Option<i64>,
    ) -> Arc<World> {
        let world = {
            let _creating = self.lock_world_creation();
            if let Some(world) = self.find_world(&name, &dimension) {
                return world;
            }
            let seed = self.resolve_world_seed(&name, seed);
            self.load_world(name, dimension, seed, None)
        };
        self.fire_world_init(&world);
        world
    }

    /// Creates a world with a generator built for its persisted or requested seed.
    /// Returns an error if this world is loaded or the generator cannot be created.
    pub fn create_world_with_generator<F>(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed_override: Option<i64>,
        create_generator: F,
    ) -> Result<Arc<World>, String>
    where
        F: FnOnce(i64) -> Result<Arc<pumpkin_world::generation::generator::WorldGenerator>, String>,
    {
        let world = {
            let _creating = self.lock_world_creation();
            if self.find_world(&name, &dimension).is_some() {
                return Err(format!("world '{name}' is already loaded"));
            }
            let seed = self.resolve_world_seed(&name, seed_override);
            let generator = create_generator(seed)?;
            self.load_world(name, dimension, seed, Some(generator))
        };
        self.fire_world_init(&world);
        Ok(world)
    }

    fn lock_world_creation(&self) -> std::sync::MutexGuard<'_, ()> {
        self.world_creation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn find_world(&self, name: &str, dimension: &Dimension) -> Option<Arc<World>> {
        // A nested name like `maps/arena` only shows its last component as the world name.
        let folder = self.basic_config.get_world_path().join(name);
        self.worlds
            .load()
            .iter()
            .find(|w| {
                w.dimension == *dimension
                    && (w.get_world_name() == name || w.level.level_folder.root_folder == folder)
            })
            .cloned()
    }

    fn resolve_world_seed(&self, name: &str, seed_override: Option<i64>) -> i64 {
        let has_sibling_dimension = self
            .worlds
            .load()
            .iter()
            .any(|world| world.get_world_name() == name);
        let world_path = self.basic_config.get_world_path().join(name);
        let level_info = self.level_info.load();
        let existing_settings =
            pumpkin_world::world_info::data_files::read_world_gen_settings(&world_path);
        if let Some(custom_seed) = seed_override {
            if let Some(settings) = existing_settings {
                if settings.seed != custom_seed {
                    warn!(
                        "Ignoring conflicting custom seed {custom_seed} for world at {}; keeping persisted seed {}",
                        world_path.display(),
                        settings.seed
                    );
                }
                settings.seed
            } else if has_sibling_dimension
                || std::fs::read_dir(&world_path).is_ok_and(|mut entries| entries.next().is_some())
            {
                warn!(
                    "Ignoring custom seed {custom_seed} for existing world at {}; keeping server seed {}",
                    world_path.display(),
                    level_info.world_gen_settings.seed
                );
                level_info.world_gen_settings.seed
            } else {
                let mut settings = level_info.world_gen_settings.clone();
                settings.seed = custom_seed;
                if let Err(err) = pumpkin_world::world_info::data_files::write_world_gen_settings(
                    &world_path,
                    &settings,
                    level_info.data_version,
                ) {
                    error!(
                        "Failed to persist custom seed for world at {}: {err}",
                        world_path.display()
                    );
                }
                custom_seed
            }
        } else {
            existing_settings.map_or(level_info.world_gen_settings.seed, |settings| settings.seed)
        }
    }

    /// Loads a world and publishes it. Callers hold the creation lock and fire
    /// `WorldInitEvent` after releasing it, since its handlers may create other worlds.
    fn load_world(
        self: &Arc<Self>,
        name: String,
        dimension: Dimension,
        seed: i64,
        generator: Option<Arc<pumpkin_world::generation::generator::WorldGenerator>>,
    ) -> Arc<World> {
        let world_path = self.basic_config.get_world_path().join(name);
        let registry = self.block_registry.clone();
        let l_info = self.level_info.clone();
        let weak = Arc::downgrade(self);
        let config = Arc::new(self.advanced_config.world.clone());

        let dimension = self
            .datapack_manager
            .with_dimension_type_attributes(dimension);
        let level = if let Some(generator) = generator {
            pumpkin_world::level::Level::from_root_folder_with_world_gen(
                &config,
                world_path,
                seed,
                dimension.clone(),
                generator,
            )
        } else {
            pumpkin_world::dimension::into_level(dimension.clone(), &config, world_path, seed)
        };
        let world: World = World::load(level.clone(), l_info, dimension, registry, weak);
        let world = Arc::new(world);
        let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
        level.world_portal.store(Arc::new(Some(portal)));
        world.attach_level_hooks();
        self.worlds.rcu(|worlds| {
            let mut new_worlds = (**worlds).clone();
            new_worlds.push(world.clone());
            new_worlds
        });
        world
    }

    fn fire_world_init(self: &Arc<Self>, world: &Arc<World>) {
        let event =
            crate::plugin::api::events::world::world_init::WorldInitEvent::new(world.clone());
        self.plugin_manager.fire_blocking(self, event);
    }

    pub async fn unload_world(&self, name: &str) -> Result<(), String> {
        let worlds = self.worlds.load();
        let world_to_unload = worlds
            .iter()
            .find(|w| w.get_world_name() == name || w.dimension.minecraft_name == name)
            .cloned()
            .ok_or_else(|| format!("World '{name}' not found"))?;

        if pumpkin_scheduler::RegionContext::current()
            .is_some_and(|context| world_to_unload.regions().contains_context(&context))
        {
            return Err(format!(
                "Cannot unload world '{name}' from one of its region operations"
            ));
        }

        if let Some(first_world) = worlds.first()
            && Arc::ptr_eq(first_world, &world_to_unload)
        {
            return Err("Cannot unload the primary/default world".to_string());
        }

        let player_count = world_to_unload.players.load().len();
        if player_count > 0 {
            return Err(format!(
                "Cannot unload world '{name}': {player_count} players are still in this world"
            ));
        }

        world_to_unload.shutdown().await;
        world_to_unload.unload().await;
        // Unload handlers can reopen regions after shutdown flushed them.
        world_to_unload.level.flush_all_regions().await;
        // Break the Level-to-World reference after the last unload callback.
        world_to_unload.level.world_portal.store(Arc::new(None));

        self.worlds.rcu(|w_list| {
            let mut new_list = (**w_list).clone();
            new_list.retain(|w| !Arc::ptr_eq(w, &world_to_unload));
            new_list
        });

        Ok(())
    }

    pub fn save_world_info(&self) -> Result<(), WorldInfoError> {
        let mut level_data = (**self.level_info.load()).clone();
        if let Some(world) = self
            .worlds
            .load()
            .iter()
            .find(|world| world.dimension == Dimension::OVERWORLD)
        {
            level_data.day_time = world.get_time_of_day();
        }
        self.world_info_writer
            .write_world_info(&level_data, &self.basic_config.get_world_path())
    }

    pub fn reload_datapacks(&self, server: &Arc<Self>) {
        let enabled_packs = self.level_info.load().data_packs.enabled.clone();
        let world_path = self.basic_config.get_world_path();
        self.datapack_manager
            .load_all(&world_path, &enabled_packs, &self.recipe_manager);

        let source = crate::command::CommandSender::Console.into_source(server);
        let _ = self
            .datapack_manager
            .execute_function(server, &source, "#minecraft:load");

        let dynamic_recipes = self.recipe_manager.get_dynamic_recipes_internal();
        for player in self.get_all_players() {
            if let crate::net::ClientPlatform::Java(java_client) = player.client.as_ref() {
                let add_packet = pumpkin_protocol::java::client::play::CRecipeBookAdd::new(
                    true,
                    &dynamic_recipes,
                );
                if let Ok(data) = java_client.serialize_packet(&add_packet) {
                    java_client.try_enqueue_packet(data);
                }
            }
        }
    }

    #[must_use]
    pub fn get_known_packs<'a>(
        &self,
        server_version: &'a str,
        loaded_packs: &'a [crate::data::datapack::LoadedDatapack],
    ) -> Vec<pumpkin_protocol::KnownPack<'a>> {
        self.datapack_manager
            .get_known_packs(self, server_version, loaded_packs)
    }

    #[must_use]
    pub fn get_enabled_features(&self) -> Vec<&'static str> {
        DatapackManager::get_enabled_features(self)
    }

    #[must_use]
    pub fn is_feature_enabled(&self, feature: &str) -> bool {
        DatapackManager::is_feature_enabled(self, feature)
    }

    pub async fn save_all(&self) -> Result<(), String> {
        self.management_hub.broadcast_server_saving();

        if let Err(err) = self.save_world_info() {
            error!("Failed to save world info: {err}");
            return Err(format!("Failed to save world info: {err}"));
        }

        if let Err(err) = self.player_data_storage.save_all_players(self) {
            error!("Failed to save player data: {err}");
            return Err(format!("Failed to save player data: {err}"));
        }

        if let Err(err) = self
            .advancement_manager
            .save_all_players(&self.get_all_players())
            .await
        {
            error!("Failed to save player advancements: {err}");
            return Err(format!("Failed to save player advancements: {err}"));
        }

        for world in self.worlds.load().iter() {
            world.save().await;
        }

        self.management_hub.broadcast_server_saved();

        Ok(())
    }

    /// Adds a new player to the server.
    ///
    /// This function takes an `Arc<Client>` representing the connected client and performs the following actions:
    ///
    /// 1. Generates a new entity ID for the player.
    /// 2. Determines the player's gamemode (defaulting to Survival if not specified in configuration).
    /// 3. **(TODO: Select default from config)** Selects the world for the player (currently uses the first world).
    /// 4. Creates a new `Player` instance using the provided information.
    /// 5. Adds the player to the chosen world.
    /// 6. **(TODO: Config if we want increase online)** Optionally updates server listing information based on the player's configuration.
    ///
    /// # Arguments
    ///
    /// * `client`: An `Arc<Client>` representing the connected client.
    ///
    /// # Returns
    ///
    /// A tuple containing:
    ///
    /// - `Arc<Player>`: A reference to the newly created player object.
    /// - `Arc<World>`: A reference to the world the player was added to.
    ///
    /// # Note
    ///
    /// You still have to spawn the `Player` in a `World` to let them join and make them visible.
    fn load_player_world(
        &self,
        id: &uuid::Uuid,
    ) -> Option<(Arc<World>, Option<pumpkin_nbt::compound::NbtCompound>)> {
        if self.worlds.load().is_empty() {
            return None;
        }
        let respawn_world = self.find_respawn_dimension();
        let Ok(Some(data)) = self.player_data_storage.load_data(id) else {
            return Some((respawn_world, None));
        };
        let Some(dimension_key) = data.get_string("Dimension") else {
            return Some((respawn_world, Some(data)));
        };
        let Some(dimension) = Dimension::from_name(dimension_key) else {
            warn!("Invalid dimension key in player data: {dimension_key}");
            return Some((respawn_world, Some(data)));
        };
        Some((self.get_world_from_dimension(dimension), Some(data)))
    }

    pub fn add_player(
        self: &Arc<Self>,
        client: Arc<ClientPlatform>,
        profile: GameProfile,
        config: Option<PlayerConfig>,
    ) -> Option<(Arc<Player>, Arc<World>)> {
        let gamemode = self
            .defaultgamemode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gamemode;

        let (world, nbt) = self.load_player_world(&profile.id)?;

        let mut player = Player::new(
            client,
            profile,
            config.clone().unwrap_or_default(),
            &world,
            gamemode,
        );

        if let Some(mut nbt_data) = nbt {
            player.read_nbt(&mut nbt_data);
            // The data file itself proves this is a returning player. Older Bedrock
            // sessions could persist HasPlayedBefore as false and mask a valid Pos.
            player.has_played_before.store(true, Ordering::Relaxed);
        }

        // Wrap in Arc after data is loaded
        let player = Arc::new(player);
        // Joining already sends play packets, which must reach `PacketSentEvent` for translation.
        player.client.set_player(player.clone());
        let player_clone = player.clone();
        self.spawn_task(async move {
            let properties = player_clone.gameprofile.properties.load().clone();
            if let Some(mut skin) = Player::fetch_skin(&properties).await {
                if skin.skin_id == "Standard_Custom" {
                    let skin_id = format!("pumpkin:{}", player_clone.gameprofile.id);
                    skin.skin_id.clone_from(&skin_id);
                    skin.full_id = skin_id;
                }
                player_clone.bedrock_skin.store(Arc::new(skin));
            }
        });
        {
            let mut advancements = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Err(e) = advancements.load() {
                warn!("Error loading player {}: {e}", player.gameprofile.id);
            }
            advancements.player = Arc::downgrade(&player);
        };

        self.admit_new_player(player, world, config)
    }

    fn admit_new_player(
        self: &Arc<Self>,
        player: Arc<Player>,
        world: Arc<World>,
        config: Option<PlayerConfig>,
    ) -> Option<(Arc<Player>, Arc<World>)> {
        send_cancellable_blocking! {{
            self;
            &mut PlayerLoginEvent::new(player.clone(), TextComponent::text("You have been kicked from the server"));
            'after: {
                player.screen_handler_sync_handler.store_player(player.clone());
                if !self.admit_player(&world, &player) {
                    player.kick(DisconnectReason::Shutdown, &TextComponent::text("Server stopped"));
                    player.client.clear_player();
                    return None;
                }
                Some({
                    if player.client.should_persist_player_data() {
                        let mut user_cache = self
                            .data
                            .user_cache
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        user_cache.upsert(player.gameprofile.id, player.gameprofile.name.clone());
                    }

                    // TODO: Config if we want increase online
                    if let Some(config) = config {
                        // TODO: Config so we can also just ignore this hehe
                        if config.server_listing {
                            self.listing
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .add_player(&player);
                        }
                    }

                    let player_dto = crate::net::management::dto::PlayerDto::new(
                        Some(player.gameprofile.id),
                        Some(player.gameprofile.name.clone()),
                    );
                    self.management_hub.broadcast_player_joined(&player_dto);
                    if self.telemetry_config.enabled
                        && !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                    {
                        self.telemetry_sessions.record_join(player.gameprofile.id);
                    }

                    (player, world)
                })
            }

            'cancelled: {
                player.kick(DisconnectReason::Kicked, &event.kick_message);
                player.client.clear_player();
                None
            }
        }}
    }

    /// Admits a simulated player whose profile and state are discarded on disconnect.
    pub async fn spawn_simulated_player(
        self: &Arc<Self>,
        world: &Arc<World>,
        name: &str,
        position: Vector3<f64>,
        gamemode: GameMode,
    ) -> Result<Arc<SimulatedPlayer>, String> {
        self.spawn_simulated_player_with_persistence(world, name, position, gamemode, false)
            .await
    }

    /// Admits a simulated player with optional persistence.
    ///
    /// Persistent players use a stable UUID based on their name and restore saved data, subject
    /// to the server's save settings. The supplied world and position are used on each spawn.
    pub async fn spawn_simulated_player_with_persistence(
        self: &Arc<Self>,
        world: &Arc<World>,
        name: &str,
        position: Vector3<f64>,
        gamemode: GameMode,
        persistent: bool,
    ) -> Result<Arc<SimulatedPlayer>, String> {
        if name.is_empty() || name.len() > 16 || name.chars().any(char::is_control) {
            return Err("Invalid simulated player name".to_string());
        }
        if !position.x.is_finite() || !position.y.is_finite() || !position.z.is_finite() {
            return Err("Invalid simulated player position".to_string());
        }
        if !self
            .worlds
            .load()
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, world))
        {
            return Err("Simulated player world is not loaded by this server".to_string());
        }
        let id = if persistent {
            uuid::Uuid::new_v3(
                &uuid::Uuid::NAMESPACE_OID,
                format!("pumpkin:simulated_player:{}", name.to_ascii_lowercase()).as_bytes(),
            )
        } else {
            uuid::Uuid::new_v4()
        };
        let profile = GameProfile {
            id,
            name: name.to_string(),
            properties: ArcSwap::new(Arc::new(Vec::new())),
            profile_actions: None,
        };
        let config = PlayerConfig {
            server_listing: false,
            ..PlayerConfig::default()
        };
        let mut player = Player::new(
            Arc::new(ClientPlatform::simulated_player(persistent)),
            profile,
            config.clone(),
            world,
            gamemode,
        );
        if persistent {
            let server = self.clone();
            player = self
                .runtime
                .spawn_blocking(move || {
                    if let Ok(Some(mut data)) = server.player_data_storage.load_data(&id) {
                        player.read_nbt(&mut data);
                    }
                    let mut advancements = player
                        .advancements
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Err(error) = advancements.load() {
                        warn!("Error loading player {id}: {error}");
                    }
                    drop(advancements);
                    player
                })
                .await
                .map_err(|error| format!("Failed to load simulated player: {error}"))?;
        }
        if self.get_player_by_name(name).is_some() {
            return Err(format!("Player '{name}' is already online"));
        }
        let player = Arc::new(player);
        player.tab_list_listed.store(false, Ordering::Relaxed);
        player.living_entity.entity.set_pos(position);
        player.has_played_before.store(true, Ordering::Relaxed);
        player.on_screen_handler_opened(&player.player_screen_handler);
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .player = Arc::downgrade(&player);

        let Some((player, world)) = self.admit_new_player(player, world.clone(), Some(config))
        else {
            return Err("Simulated player login was cancelled".to_string());
        };
        world.announce_player_join(&player, self).await;
        Ok(Arc::new(SimulatedPlayer::new(player, Arc::downgrade(self))))
    }

    pub fn remove_player(&self, player: &Player) {
        if self.telemetry_config.enabled {
            self.telemetry_sessions.record_leave(player);
        }
        let player_dto = crate::net::management::dto::PlayerDto::new(
            Some(player.gameprofile.id),
            Some(player.gameprofile.name.clone()),
        );
        self.management_hub.broadcast_player_left(&player_dto);

        player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::LeaveGame as i32,
            1,
        );
        // TODO: Config if we want decrease online
        self.listing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_player(player);
        self.forget_player(player);
        // Break the Arc cycle between the player and its client.
        player.client.clear_player();
    }

    /// Adds the player to `world` unless shutdown already closed admission.
    pub(crate) fn admit_player(&self, world: &World, player: &Arc<Player>) -> bool {
        let closed = self
            .admission_closed
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !*closed && world.add_player(player).is_ok()
    }

    pub(crate) fn has_scoreboard_recipient(&self, player: &Player) -> bool {
        self.players
            .load()
            .iter()
            .any(|other| std::ptr::eq(other.as_ref(), player))
    }

    /// Enqueues the first scoreboard snapshot once the client can receive play packets.
    pub(crate) fn initialize_scoreboard(&self, player: &Arc<Player>) {
        let shared = self
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let custom = player
            .custom_scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if player.client.closed() || self.has_scoreboard_recipient(player) {
            return;
        }

        match (player.client.as_ref(), custom.as_ref()) {
            (ClientPlatform::Java(_), Some(CustomScoreboard::Java(board))) => {
                board.send_to_player(player);
            }
            (ClientPlatform::Bedrock(_), Some(CustomScoreboard::Bedrock(board))) => {
                board.send_to_player(player);
            }
            _ => shared.send_to_player(player),
        }
        // Subscribe before releasing either lock, so a change is in the snapshot or follows it.
        self.track_scoreboard_player(player);
    }

    fn track_scoreboard_player(&self, player: &Arc<Player>) {
        self.players.rcu(|players| {
            let mut players = (**players).clone();
            if !player.client.closed() {
                players.push(player.clone());
            }
            players
        });
    }

    /// Takes `player` out of the server's players.
    fn forget_player(&self, player: &Player) {
        self.players.rcu(|players| {
            players
                .iter()
                .filter(|other| !std::ptr::eq(other.as_ref(), player))
                .cloned()
                .collect::<Vec<_>>()
        });
    }

    /// Refuses all later joins. Returns once every join in progress is in a world
    pub fn close_admission(&self) {
        *self
            .admission_closed
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    }

    /// Asks this server to stop: the ticker ends and a standalone server stops accepting
    /// connections and shuts down.
    pub fn stop(&self) {
        self.stop_token.cancel();
    }

    pub async fn shutdown(&self) {
        self.management_hub.broadcast_server_stopping();

        server_test_manager::stop_game_tests(self);
        self.game_test_driver.shutdown().await;

        self.tasks.close();
        debug!("Awaiting tasks for server");
        self.tasks.wait().await;
        debug!("Done awaiting tasks for server");

        info!("Starting worlds");
        for world in self.worlds.load().iter() {
            world.shutdown().await;
        }
        if let Err(err) = self.save_world_info() {
            error!("Failed to save level.dat: {err}");
        }
        info!("Completed worlds");
    }

    /// Broadcasts a packet to all players in all worlds.
    ///
    /// This function sends the specified packet to every connected player in every world managed by the server.
    ///
    /// # Arguments
    ///
    /// * `packet`: A reference to the packet to be broadcast. The packet must implement the `ClientPacket` trait.
    pub fn broadcast_packet_all<P: ClientPacket>(&self, packet: &P) {
        for world in self.worlds.load().iter() {
            world.broadcast_packet_all(packet);
        }
    }

    /// Broadcasts custom server links to all players on the server.
    pub fn broadcast_server_links(&self, links: &[pumpkin_protocol::Link<'_>]) {
        let packet = pumpkin_protocol::java::client::play::CPlayServerLinks::new(links);
        self.broadcast_packet_all(&packet);
    }

    pub fn broadcast_tab_list_header_footer(&self, header: &TextComponent, footer: &TextComponent) {
        let packet = CTabList::new(header, footer);
        for world in self.worlds.load().iter() {
            for player in world.players.load().iter() {
                *player
                    .tab_list_header
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = header.clone();
                *player
                    .tab_list_footer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = footer.clone();
            }
            world.broadcast_packet_all(&packet);
        }
    }

    /// Broadcasts a message to all worlds.
    ///
    /// Returns the message and sender that plugins accepted, or [`None`] if a
    /// plugin cancelled the broadcast through [`ServerBroadcastEvent`].
    pub fn broadcast_message(
        self: &Arc<Self>,
        message: &TextComponent,
        sender_name: &TextComponent,
        chat_type: u8,
        target_name: Option<&TextComponent>,
    ) -> Option<(TextComponent, TextComponent)> {
        let mut event = ServerBroadcastEvent::new(message.clone(), sender_name.clone());
        event = self.plugin_manager.fire_blocking(self, event);
        if event.cancelled {
            return None;
        }
        for world in self.worlds.load().iter() {
            world.broadcast_message(&event.message, &event.sender, chat_type, target_name);
        }
        Some((event.message, event.sender))
    }

    pub fn broadcast_chat_message(
        self: &Arc<Self>,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&crate::entity::player::Player) -> bool,
        sender_player: Option<&Arc<crate::entity::player::Player>>,
        chat_type: pumpkin_protocol::codec::var_int::VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        for world in self.worlds.load().iter() {
            world.broadcast_chat_message(
                message,
                &is_filtered,
                sender_player,
                chat_type,
                sender_name,
                target_name,
            );
        }
    }

    /// Gets the current difficulty of the server.
    pub fn get_difficulty(&self) -> Difficulty {
        self.level_info.load().difficulty
    }

    /// Sets the difficulty of the server.
    ///
    /// This function updates the difficulty level of the server and broadcasts the change to all players.
    /// It also iterates through all worlds to ensure the difficulty is applied consistently.
    /// If `force_update` is `Some(true)`, the difficulty will be set regardless of the current state.
    /// If `force_update` is `Some(false)` or `None`, the difficulty will only be updated if it is not locked.
    ///
    /// # Arguments
    ///
    /// * `difficulty`: The new difficulty level to set. This should be one of the variants of the `Difficulty` enum.
    /// * `force_update`: An optional boolean that, if set to `Some(true)`, forces the difficulty to be updated even if it is currently locked.
    ///
    /// # Note
    ///
    /// This function does not handle the actual mob spawn options update, which is a TODO item for future implementation.
    pub fn set_difficulty(&self, difficulty: Difficulty, force_update: bool) {
        let current_info = self.level_info.load();
        if current_info.difficulty_locked && !force_update {
            return;
        }

        let new_difficulty = if self.basic_config.hardcore {
            Difficulty::Hard
        } else {
            difficulty
        };

        let mut new_info = (**current_info).clone();

        new_info.difficulty = new_difficulty;
        let locked = new_info.difficulty_locked;
        self.level_info.store(Arc::new(new_info));

        for world in self.worlds.load().iter() {
            world.set_difficulty(new_difficulty);
            world.broadcast_editioned(
                &CChangeDifficulty::new(new_difficulty as u8, locked),
                &pumpkin_protocol::bedrock::client::CSetDifficulty {
                    difficulty: (new_difficulty as u32).into(),
                },
            );
        }
    }

    /// Sets the difficulty lock status of the server and broadcasts the update to all players.
    pub fn set_difficulty_locked(&self, locked: bool) {
        let current_info = self.level_info.load();
        let mut new_info = (**current_info).clone();
        new_info.difficulty_locked = locked;
        let difficulty = new_info.difficulty;
        self.level_info.store(Arc::new(new_info));

        for world in self.worlds.load().iter() {
            world.broadcast_editioned(
                &CChangeDifficulty::new(difficulty as u8, locked),
                &pumpkin_protocol::bedrock::client::CSetDifficulty {
                    difficulty: (difficulty as u32).into(),
                },
            );
        }
    }

    /// Searches for a player by their username across all worlds.
    ///
    /// This function iterates through each world managed by the server and attempts to find a player with the specified username.
    /// If a player is found in any world, it returns an `Arc<Player>` reference to that player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `name`: The username of the player to search for.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not found.
    pub fn get_player_by_name(&self, name: &str) -> Option<Arc<Player>> {
        for world in self.worlds.load().iter() {
            if let Some(player) = world.get_player_by_name(name) {
                return Some(player);
            }
        }
        None
    }

    pub fn get_players_by_ip(&self, ip: IpAddr) -> Vec<Arc<Player>> {
        let mut players = Vec::<Arc<Player>>::new();

        for world in self.worlds.load().iter() {
            for player in world.players.load().iter() {
                if player.client.remote_ip() == Some(ip) {
                    players.push(player.clone());
                }
            }
        }

        players
    }

    /// Returns all players from all worlds.
    pub fn get_all_players(&self) -> Vec<Arc<Player>> {
        let mut players = Vec::<Arc<Player>>::new();

        for world in self.worlds.load().iter() {
            players.extend(world.players.load().iter().cloned());
        }

        players
    }

    pub fn for_each_player<F>(&self, mut f: F)
    where
        F: FnMut(&Arc<Player>),
    {
        let worlds = self.worlds.load();

        for world in worlds.iter() {
            let players = world.players.load();
            for player in players.iter() {
                f(player);
            }
        }
    }

    /// Returns a random player from any of the worlds, or `None` if all worlds are empty.
    pub fn get_random_player(&self) -> Option<Arc<Player>> {
        let players = self.get_all_players();
        players.choose(&mut rand::rng()).map(Arc::<_>::clone)
    }

    /// Searches for a player by their UUID across all worlds.
    ///
    /// This function iterates through each world managed by the server and attempts to find a player with the specified UUID.
    /// If a player is found in any world, it returns an `Arc<Player>` reference to that player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the player to search for.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not found.
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<Player>> {
        for world in self.worlds.load().iter() {
            if let Some(player) = world.get_player_by_uuid(id) {
                return Some(player);
            }
        }
        None
    }

    /// Counts connected players across all worlds, excluding simulated players.
    ///
    /// This function iterates through each world and counts connected network players.
    ///
    /// # Returns
    ///
    /// The number of connected network players.
    pub fn get_player_count(&self) -> usize {
        let mut count = 0;
        for world in self.worlds.load().iter() {
            count += world
                .players
                .load()
                .iter()
                .filter(|player| {
                    !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                })
                .count();
        }
        count
    }

    /// Similar to [`Server::get_player_count`] >= n, but may be more efficient since it stops its iteration through all worlds as soon as n players were found.
    pub fn has_n_players(&self, n: usize) -> bool {
        let mut count = 0;
        for world in self.worlds.load().iter() {
            count += world
                .players
                .load()
                .iter()
                .filter(|player| {
                    !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
                })
                .count();
            if count >= n {
                return true;
            }
        }
        false
    }

    /// Returns the maximum number of players allowed on the server.
    #[must_use]
    pub const fn max_players(&self) -> u32 {
        self.advanced_config.networking.java.max_players
    }

    /// Starts the background telemetry task if enabled in configuration.
    pub fn start_telemetry(self: &Arc<Self>) {
        crate::telemetry::start_telemetry(self.clone());
    }

    /// Starts the background update checker task if enabled in configuration.
    pub fn start_update_checker(self: &Arc<Self>) {
        crate::update_checker::start_update_checker(self);
    }

    /// Notifies a joining player in chat if they are an operator and a Pumpkin update is available.
    pub fn notify_update_if_op(&self, player: &Player) {
        crate::update_checker::notify_update_if_op(self, player);
    }

    /// Generates a new container id.
    pub fn new_container_id(&self) -> u32 {
        self.container_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Generates a new map id.
    pub fn next_map_id(&self) -> i32 {
        let id = self.map_id.fetch_add(1, Ordering::SeqCst);
        self.level_info.rcu(|level_info| {
            let mut new_level_info = (**level_info).clone();
            new_level_info.map_id = self.map_id.load(Ordering::SeqCst);
            new_level_info
        });
        id
    }

    pub const fn get_branding(&self) -> CPluginMessage<'_> {
        self.branding.get_branding()
    }

    pub const fn get_status(&self) -> &std::sync::Mutex<CachedStatus> {
        &self.listing
    }

    async fn get_or_init_key_store(&self) -> &Arc<KeyStore> {
        self.key_store
            .get_or_init(|| async {
                let (tx, rx) = tokio::sync::oneshot::channel();
                self.compute_executor.spawn(move || {
                    let _ = tx.send(Arc::new(KeyStore::new()));
                });
                rx.await.unwrap_or_else(|_| Arc::new(KeyStore::new()))
            })
            .await
    }

    pub async fn encryption_request<'a>(
        &'a self,
        verification_token: &'a [u8; 4],
        should_authenticate: bool,
    ) -> CEncryptionRequest<'a> {
        self.get_or_init_key_store().await.encryption_request(
            "",
            verification_token,
            should_authenticate,
        )
    }

    pub async fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, EncryptionError> {
        let key_store = self.get_or_init_key_store().await.clone();
        let data = data.to_vec();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.compute_executor.spawn(move || {
            let _ = tx.send(key_store.decrypt(&data));
        });
        rx.await.map_err(|_| EncryptionError::FailedDecrypt)?
    }

    pub fn digest_secret(&self, secret: &[u8]) -> String {
        self.key_store.get().map_or_else(
            || KeyStore::new().get_digest(secret),
            |key_store| key_store.get_digest(secret),
        )
    }

    /// Vanilla `ServerCommonPacketListenerImpl.suspendFlushing`. Returns the suspended players.
    fn suspend_player_flushes(&self) -> Vec<Arc<Player>> {
        let mut suspended = Vec::new();
        self.for_each_player(|player| {
            if let Some(java) = player.client.java() {
                java.suspend_flushing();
                suspended.push(player.clone());
            }
        });
        suspended
    }

    /// Vanilla `resumeFlushing` / `Connection.flushChannel` at tick end (~50ms).
    /// Resumes the suspended set, not a fresh world scan
    /// off-tick respawn or world change can leave a player in no world's list at tick end.
    fn resume_player_flushes(suspended: &[Arc<Player>]) {
        for player in suspended {
            if let Some(java) = player.client.java() {
                java.resume_flushing();
            }
        }
    }

    /// Runs one server tick and waits for its world ticks to finish.
    ///
    /// When the game is frozen, the server still processes player input
    /// and network updates. A step or sprint can advance gameplay as well.
    ///
    /// # Errors
    ///
    /// Returns an error if a tick or the final block update flush fails.
    // ASYNC: Waits for region locks and CPU jobs without occupying a tick worker.
    pub async fn tick(self: &Arc<Self>) -> Result<(), crate::world::region::RegionAccessError> {
        self.tick_at(None).await
    }

    async fn tick_at(
        self: &Arc<Self>,
        time: Option<pumpkin_world::region::RegionTickTime>,
    ) -> Result<(), crate::world::region::RegionAccessError> {
        let server = self.clone();
        let suspended = self
            .simulation_executor
            .run_single_threaded(move || server.suspend_player_flushes())
            .await?;
        let result = if self.tick_rate_manager.runs_game_elements() {
            self.tick_worlds_at(time.filter(|_| !self.tick_rate_manager.is_frozen()))
                .await
        } else {
            self.sync_game_time();
            self.tick_players_and_network().await
        };
        let worlds = self.worlds.load_full();
        let flushed = futures::future::join_all(worlds.iter().map(World::flush_tick_blocks)).await;
        // Resume every connection even when one world fails to flush.
        self.simulation_executor
            .run(move || Self::resume_player_flushes(&suspended))
            .await?;
        result?;
        for (world, flush) in worlds.iter().zip(flushed) {
            if let Err(error) = flush
                && !(world.regions().is_closed() && error.is_owner_unavailable())
            {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Processes players and pending updates while world simulation is frozen.
    ///
    /// Waits for the last regional turns to finish so that a player cannot
    /// tick here while still processing input from a previous tick.
    ///
    /// # Errors
    ///
    /// Returns an error if a regional turn failed or the server cannot
    /// process a world's pending updates or player input.
    pub async fn tick_players_and_network(
        self: &Arc<Self>,
    ) -> Result<(), crate::world::region::RegionAccessError> {
        let worlds = self.worlds.load_full();
        for world in worlds.iter() {
            if world.regions().is_closed() {
                continue;
            }
            let result: Result<(), crate::world::region::RegionAccessError> = async {
                world.finish_regional_ticks().await?;
                world.maintain_regions().await?;
                world
                    .flush_tick_updates(false, &pumpkin_world::region::DeferredRegions::default())
                    .await?;
                world.process_player_packets(self).await?;
                let ticking_server = self.clone();
                world
                    .run_player_batches(
                        world.players.load_full().iter().cloned().collect(),
                        move |_, player| player.tick(&ticking_server),
                    )
                    .await?;
                world.maintain_regions().await?;
                Ok(())
            }
            .await;
            if let Err(error) = result
                && !(world.regions().is_closed() && error.is_owner_unavailable())
            {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Runs scheduled server work and ticks all worlds without a deadline.
    ///
    /// Use [`Self::tick`] when the call should also respect the freeze state
    /// and flush pending block changes to clients.
    ///
    /// # Errors
    ///
    /// Returns an error if the server cannot run the scheduled work or a
    /// world tick fails.
    pub async fn tick_worlds(
        self: &Arc<Self>,
    ) -> Result<(), crate::world::region::RegionAccessError> {
        self.tick_worlds_at(None).await
    }

    async fn tick_worlds_at(
        self: &Arc<Self>,
        time: Option<pumpkin_world::region::RegionTickTime>,
    ) -> Result<(), crate::world::region::RegionAccessError> {
        let server = self.clone();
        self.simulation_executor
            .run(move || {
                let source = crate::command::CommandSender::Console
                    .into_source(&server)
                    .with_silent();
                let _ =
                    server
                        .datapack_manager
                        .execute_function(&server, &source, "#minecraft:tick");

                server.plugin_manager.tick_loaders(&server);
                server.scheduled_functions.tick(
                    &server,
                    server.tick_count.load(std::sync::atomic::Ordering::Relaxed) as u64,
                );

                server.sync_game_time();
            })
            .await?;
        let worlds = self.worlds.load_full();
        let results =
            futures::future::join_all(worlds.iter().map(|world| world.tick_at(self, time))).await;
        for (world, result) in worlds.iter().zip(results) {
            if let Err(error) = result
                && !(world.regions().is_closed() && error.is_owner_unavailable())
            {
                return Err(error);
            }
        }
        let server = self.clone();
        self.simulation_executor
            .run(move || server.player_data_storage.tick(&server))
            .await?;
        Ok(())
    }

    /// Vanilla `tickChildren` "timeSync": every 20 ticks, also while frozen.
    /// Sync before `tickTime()`. `tick_count + 1` is this vanilla tick.
    fn sync_game_time(&self) {
        if self.tick_count.load(Ordering::Relaxed).wrapping_add(1) % 20 == 0
            && let Some(overworld) =
                self.worlds.load().iter().find(|world| {
                    world.dimension.minecraft_name == Dimension::OVERWORLD.minecraft_name
                })
        {
            overworld.force_game_time_synchronization(self);
        }
    }

    /// Updates the tick time statistics with the duration of the last tick.
    pub fn update_tick_times(&self, tick_duration_nanos: i64) {
        let tick_count = self.tick_count.fetch_add(1, Ordering::Relaxed);
        let index = (tick_count % 100) as usize;

        let mut tick_times = self
            .tick_times_nanos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let old_time = tick_times[index];
        tick_times[index] = tick_duration_nanos;
        drop(tick_times);

        self.aggregated_tick_times_nanos
            .fetch_add(tick_duration_nanos - old_time, Ordering::Relaxed);

        let target_tick_nanos = self.tick_rate_manager.nanoseconds_per_tick();
        let idle_nanos = target_tick_nanos.saturating_sub(tick_duration_nanos);

        let sample_slice = [
            tick_duration_nanos.max(target_tick_nanos),
            tick_duration_nanos,
            0,
            idle_nanos,
        ];
        let packet = pumpkin_protocol::java::client::play::CDebugSample::new(
            &sample_slice,
            pumpkin_protocol::codec::var_int::VarInt(0),
        );
        for world in self.worlds.load().iter() {
            let players = world.players.load();
            let recipients = players
                .iter()
                .filter(|player| {
                    player.subscribed_debug_sample.load(Ordering::Relaxed)
                        && player.permission_lvl.load() >= pumpkin_util::PermissionLvl::Two
                })
                .filter_map(|player| player.client.java());
            World::broadcast_java_clients(&packet, recipients);
        }
    }

    /// Gets the rolling average tick time over the last 100 ticks, in nanoseconds.
    pub fn get_average_tick_time_nanos(&self) -> i64 {
        let tick_count = self.tick_count.load(Ordering::Relaxed);
        let sample_size = (tick_count as usize).min(100);
        if sample_size == 0 {
            return 0;
        }
        self.aggregated_tick_times_nanos.load(Ordering::Relaxed) / sample_size as i64
    }

    /// Returns the average Milliseconds Per Tick (MSPT).
    pub fn get_mspt(&self) -> f64 {
        let avg_nanos = self.get_average_tick_time_nanos();
        // Convert nanoseconds to decimal milliseconds
        avg_nanos as f64 / 1_000_000.0
    }

    /// Returns the Ticks Per Second (TPS).
    pub fn get_tps(&self) -> f64 {
        let mspt = self.get_mspt();
        if mspt <= 0.0 {
            return 0.0;
        }
        1000.0 / mspt
    }

    /// Returns a copy of the last 100 tick times.
    pub fn get_tick_times_nanos_copy(&self) -> [i64; 100] {
        *self
            .tick_times_nanos
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub async fn register_service(self: &Arc<Self>, service_name: String) {
        let service_event =
            crate::plugin::api::events::server::service_register::ServiceRegisterEvent::new(
                service_name,
            );
        self.plugin_manager.fire(self, service_event).await;
    }

    pub async fn unregister_service(self: &Arc<Self>, service_name: String) {
        let service_event =
            crate::plugin::api::events::server::service_unregister::ServiceUnregisterEvent::new(
                service_name,
            );
        self.plugin_manager.fire(self, service_event).await;
    }

    pub async fn tab_complete(self: &Arc<Self>, buffer: String, completions: Vec<String>) {
        let tab_event = crate::plugin::api::events::server::tab_complete::TabCompleteEvent::new(
            buffer,
            completions,
        );
        self.plugin_manager.fire(self, tab_event).await;
    }

    pub async fn enable_plugin(self: &Arc<Self>, plugin_name: String) {
        let enable_event =
            crate::plugin::api::events::server::plugin_enable::PluginEnableEvent::new(plugin_name);
        self.plugin_manager.fire(self, enable_event).await;
    }

    pub async fn disable_plugin(self: &Arc<Self>, plugin_name: String) {
        let disable_event =
            crate::plugin::api::events::server::plugin_disable::PluginDisableEvent::new(
                plugin_name,
            );
        self.plugin_manager.fire(self, disable_event).await;
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{
        AdvancedConfiguration, BasicConfiguration, Dimension, Server, TelemetryConfig, VanillaData,
    };
    use crate::plugin::{
        BoxFuture, EventRoHandler,
        api::events::{EventPriority, world::world_load::WorldUnloadEvent},
    };
    use pumpkin_config::chunk::{AnvilChunkConfig, ChunkConfig};
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
    use std::{
        fs,
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[tokio::test]
    async fn disconnect_releases_player_and_inventory() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::{java_sound_recipient, server};

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld")?;
        let (player, _peer) = java_sound_recipient(&server, &world, "disconnect")?;
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        let weak = Arc::downgrade(&player);
        let client = player.client.java().ok_or("expected Java client")?;
        client.close();
        client.await_tasks().await;
        player.remove().await;
        server.remove_player(&player);
        drop(player);
        assert!(weak.upgrade().is_none());
        for world in server.worlds.load().iter() {
            world.shutdown().await;
        }
        Ok(())
    }

    struct ReopenRegionOnUnload {
        pos: Vector2<i32>,
        ran: AtomicBool,
    }

    impl EventRoHandler<WorldUnloadEvent> for ReopenRegionOnUnload {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a WorldUnloadEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let level = &event.world.level;
                let root = &level.level_folder.root_folder;
                assert_eq!(open_regions(root), 0);
                assert!(!level.is_chunk_loaded(&self.pos));
                assert!(level.is_chunk_generated(self.pos).await);
                assert_eq!(open_regions(root), 1);
                self.ran.store(true, Ordering::Relaxed);
            })
        }
    }

    fn open_regions(world: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| {
                path.starts_with(world) && path.extension().is_some_and(|ext| ext == "mca")
            })
            .count()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unloading_world_closes_anvil_regions() {
        let folder = tempfile::tempdir().unwrap();
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.world.chunk = ChunkConfig::Anvil(AnvilChunkConfig::default());
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await
        .unwrap();

        let pos = Vector2::new(64, 64);
        let reopen = Arc::new(ReopenRegionOnUnload {
            pos,
            ran: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_nonblocking::<WorldUnloadEvent, _>(
                reopen.clone(),
                EventPriority::Normal,
                None,
            );

        for retain_world in [false, true] {
            let world = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
            let root = world.level.level_folder.root_folder.clone();
            let chunk = ChunkData::empty_sync(pos.x, pos.y);
            chunk.mark_dirty(true);
            world.level.write_chunks(vec![(pos, chunk)]).await;

            let entities = world.level.get_entity_chunk(pos).await;
            entities.mark_dirty(true);
            world.level.write_entity_chunks(vec![(pos, entities)]).await;

            assert_eq!(open_regions(&root), 2);
            let weak = Arc::downgrade(&world);
            let retained = retain_world.then_some(world);
            server.unload_world("arena").await.unwrap();

            assert!(reopen.ran.swap(false, Ordering::Relaxed));
            assert_eq!(open_regions(&root), 0);
            drop(retained);
            assert!(weak.upgrade().is_none());
            fs::remove_dir_all(&root).unwrap();
        }
        server.shutdown().await;
    }
}
