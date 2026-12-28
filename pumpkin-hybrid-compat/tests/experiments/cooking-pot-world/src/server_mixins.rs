//! The mixins of a Fabric JAR into Minecraft's classes, which the general frontend compiles as
//! handlers on the server's objects: the engine calls each handler at the hook for its
//! injection point, and its slots run on Pumpkin's objects with vanilla's semantics. Alternate
//! Current replaces vanilla's redstone wire this way.
//!
//! The objects of a call live in its scope until the outer call ends, so a handler the server
//! reaches again from a slot sees them. Constants of Java (directions, blocks, block states,
//! dimension keys) keep one handle for the process, since the module's statics hold them.

use super::aot_plugins::{PilotLoader, metadata};
use pumpkin_command::{errors::error_types::LiteralCommandErrorType, node::CommandExecutorResult};
use pumpkin_core::{
    block::blocks::redstone::redstone_wire::{WIRE_HOOKS, WireHooks},
    command::{
        argument_builder::{ArgumentBuilder, argument as argument_node, command, literal},
        argument_types::{
            core::{
                bool::BoolArgumentType, integer::IntegerArgumentType, string::StringArgumentType,
            },
            entity::EntityArgumentType,
            identifier::IdentifierArgumentType,
            item::ItemStackArgumentType,
            resource_key::{DIMENSION_REGISTRY, ResourceKeyArgument},
        },
        context::{command_context::CommandContext, command_source::CommandSource},
        errors::{command_syntax_error::CommandSyntaxError, error_types::CommandErrorType},
        node::{
            CommandExecutor, Requirement,
            detached::{CommandDetachedNode, DetachedNode},
        },
        suggestion::{
            provider::{SuggestionProvider, SuggestionProviderResult},
            suggestions::SuggestionsBuilder,
        },
    },
    entity::player::Player,
    plugin::{
        BoxFuture, EventRwHandler,
        api::{
            Context, EventPriority, Plugin, PluginFuture,
            events::{
                block::block_break::BlockBreakEvent,
                player::{player_changed_world::PlayerChangedWorldEvent, player_custom_payload::PlayerCustomPayloadEvent, player_join::PlayerJoinEvent, player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent},
                server::{server_tick_end::ServerTickEndEvent, server_tick_start::ServerTickStartEvent},
            },
        },
    },
    server::{SAVE_HOOKS, SaveHooks, Server},
    world::World,
};
use pumpkin_data::Rotation;
use pumpkin_data::{
    Block, BlockDirection, BlockStateId, block_properties::RedstoneWireLikeProperties, structures::StructureKeys,
};
use pumpkin_data::{item_stack::ItemStack, sound::Sound};
use pumpkin_hybrid_compat::{
    Result,
    aot::{
        general::{ServerInjection, server_injections, unhooked},
        general_runtime::{
            GeneralModule, HostSlot, handle_of, integer, object_array, read_array, read_integer,
            read_string, string, wrap,
        },
    },
};
use pumpkin_util::Hand;
use pumpkin_util::random::RandomGenerator;
use pumpkin_util::{
    math::{block_box::BlockBox, position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::{
    generation::structure::structures::end_city::END_CITY_LAYOUT,
    world::{BlockAccessor, BlockFlags},
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

mod biome_modifications;
mod adventure;
mod polyglot;
pub(super) mod recipe_book;
mod recipe_sync;
pub(super) mod bukkit;
mod collective;
mod codecs;
mod components;
mod end_city;
mod engine_hooks;
mod features;
mod forge_config;
mod items;
mod level;
pub(super) mod loot;
pub(super) mod menus;
mod bodies;
pub(crate) mod living;
pub(super) mod effects;
pub(super) mod statistics;
mod dispensers;
mod hives;
mod entities;
mod fabric_registries;
mod hosted_objects;
mod mth;
mod futures;
mod game_rules;
mod block_entities;
mod blocks;
mod deferred;
mod neoforge;
mod files;
mod networking;
mod resources;
mod saved_data;
mod streams;
mod texts;
mod values;

const WIRE: &str = "net/minecraft/world/level/block/RedstoneWireBlock";
const LEVEL: &str = "net/minecraft/server/level/ServerLevel";
const COMMANDS: &str = "net/minecraft/commands/Commands";
const END_CITY: &str = "net/minecraft/world/level/levelgen/structure/structures/EndCityStructure";

/// The JAR's module, which the server's slots reach for the lambdas it hands them.
static MODULE: OnceLock<Arc<GeneralModule>> = OnceLock::new();
/// The `@Redirect` of `EndCityPieces.startHouseTower` in `EndCityStructure.generatePieces`.
static END_CITY_REDIRECT: OnceLock<ServerInjection> = OnceLock::new();
/// A mod's hook at the return of `AnvilMenu.createResult`.
static ANVIL_RESULT: OnceLock<ServerInjection> = OnceLock::new();

/// The JAR and its module's directory.
static CODE: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
static JARS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// The `CommandRegistrationCallback`s the mod registered on Fabric API's event.
/// The module's lambda objects, which may capture values; registered from the initializers,
/// they live in its permanent arena.
static COMMAND_CALLBACKS: Mutex<Vec<i64>> = Mutex::new(Vec::new());

/// Fabric API's lifecycle events a code mod listens to, and when the host fires each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lifecycle {
    /// `CommonLifecycleEvents.TAGS_LOADED(registries, client)`, once the server's tags are bound.
    TagsLoaded,
    /// `ServerLifecycleEvents.SERVER_STARTING(server)`, then `SERVER_STARTED(server)`.
    ServerStarting,
    ServerStarted,
    /// `ServerLifecycleEvents.SERVER_STOPPING(server)` and `SERVER_STOPPED(server)`.
    ServerStopping,
    ServerStopped,
    /// `ServerLevelEvents.LOAD(server, level)` and `UNLOAD(server, level)`.
    LevelLoad,
    LevelUnload,
    /// `ServerChunkEvents.CHUNK_LOAD(level, chunk, generated)` and `CHUNK_UNLOAD(level, chunk)`.
    ChunkLoad,
    ChunkUnload,
    /// `ServerPlayerEvents.JOIN(player)` and `ServerTickEvents.START_LEVEL_TICK(level)`.
    PlayerJoin,
    LevelTickStart,
    /// `AttackBlockCallback`, `AttackEntityCallback` and `UseBlockCallback`: the engine gives no
    /// face or hit result to fire them with, so their listeners are kept and not run.
    AttackBlock,
    AttackEntity,
    UseBlock,
    /// `ServerTickEvents.START_SERVER_TICK(server)` and `END_SERVER_TICK(server)`.
    ServerTickStart,
    ServerTickEnd,
    /// Listeners kept and not run yet: Pumpkin fires no counterpart with what they take.
    // shortcut: kept, not fired; fire each from Pumpkin's event when the engine gives its
    // arguments (a packet listener, a death source, a loot table builder).
    DataPackSync,
    UseEntity,
    ConnectionJoin,
    ConnectionDisconnect,
    StopSleeping,
    ChangeWorld,
    AllowDeath,
    AfterRespawn,
    LootModify,
}

/// The listeners of each lifecycle event, in registration order: the module's lambda objects,
/// which may capture values (as `this::tagsUpdated`) and live in its permanent arena, where
/// the initializers that register them run.
static LIFECYCLE: Mutex<Vec<(Lifecycle, i64)>> = Mutex::new(Vec::new());

/// Runs an event's listeners in the permanent arena, as Fabric runs them on objects that last:
/// what they keep in the mod's statics stays.
fn fire(event: Lifecycle, words: &dyn Fn() -> Vec<i64>) {
    let Some(module) = MODULE.get() else {
        return;
    };
    let listeners: Vec<i64> = LIFECYCLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(kind, _)| *kind == event)
        .map(|&(_, listener)| listener)
        .collect();
    for listener in listeners {
        let ran = reclaimable(module, || together(|| module.run_lambda(listener, &words())));
        if !matches!(ran, Ok(Some(Ok((0, _))))) {
            let target = module.lambda_call(listener).map(|(target, _)| target);
            let status = match &ran {
                // The result word means nothing after a failure.
                Ok(Some(Ok((status, _)))) => format!("estado {status}"),
                Ok(None) => "sin lambda compilada".to_owned(),
                _ => "error".to_owned(),
            };
            warn(&format!("{event:?}: el oyente {target:?} falló ({status})"));
        }
    }
}

/// The blocks code mods' features set, which a traced run reports at the stop.
static CODE_FEATURE_BLOCKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Each code mod feature type's object, which its codec's supplier made once, by the type's id.
static CODE_FEATURE_OBJECTS: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

/// The feature object of a code mod's feature type: `MapCodec.unit`'s supplier's value, made
/// once in the permanent arena, as the codec's `Lazy` keeps it.
fn code_feature_object(module: &GeneralModule, id: &str) -> Option<i64> {
    use pumpkin_hybrid_compat::aot::{SUPPLIER_GETTER, SUPPLIER_GETTER_DESCRIPTOR};
    if let Some(&(_, object)) = CODE_FEATURE_OBJECTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(known, _)| known == id)
    {
        return Some(object);
    }
    let supplier = items::CODE_FEATURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(known, _)| known == id)
        .map(|&(_, supplier)| supplier)?;
    let object = module
        .exporters(SUPPLIER_GETTER, SUPPLIER_GETTER_DESCRIPTOR)
        .into_iter()
        .find_map(|class| {
            let ran = module.in_permanent_arena(|| {
                together(|| module.call(&class, SUPPLIER_GETTER, SUPPLIER_GETTER_DESCRIPTOR, &[supplier]))
            });
            match ran {
                Ok(Ok((0, object))) if object != 0 => Some(object),
                _ => None,
            }
        })?;
    pumpkin_hybrid_compat::aot::general_runtime::retain();
    CODE_FEATURE_OBJECTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((id.to_owned(), object));
    Some(object)
}

thread_local! {
    /// Whether this thread places a code feature in the chunk `PUMPKIN_TRACE_RANDOM` names
    /// (`x,z`), whose draws are then printed.
    pub(super) static TRACE_RANDOM: Cell<bool> = const { Cell::new(false) };
}

/// Places a code mod's feature, as Minecraft's `ConfiguredFeature.place` calls `Feature.place`
/// with the generation region, the chunk generator, the random and the origin.
pub(super) fn place_code_feature(
    id: &str,
    config: &str,
    world: &mut dyn pumpkin_world::generation::feature::configured_features::FeatureWorld,
    random: &mut RandomGenerator,
    origin: pumpkin_util::math::position::BlockPos,
) -> bool {
    use pumpkin_hybrid_compat::aot::{FEATURE_PLACER, FEATURE_PLACER_DESCRIPTOR};
    let Some(module) = MODULE.get() else {
        return false;
    };
    // SAFETY: the region and the random are lent for this call only; the objects that name them
    // go with the call's scope.
    let world: *mut (dyn pumpkin_world::generation::feature::configured_features::FeatureWorld + 'static) =
        unsafe { std::mem::transmute(world) };
    let random: *mut RandomGenerator = random;
    if let Some(placed) = features::place(id, config, world, random, origin) {
        return placed;
    }
    let Some(feature) = code_feature_object(module, id) else {
        warn(&format!("feature {id}: sin objeto del mod"));
        return false;
    };
    // What the feature keeps between placements (its targets, its caches) lives in its fields:
    // a placement that keeps something keeps all it made.
    // shortcut: what such a placement made and dropped stays too; give the module a collector
    // if long runs with code features fill the permanent arena.
    let traced = std::env::var("PUMPKIN_TRACE_RANDOM").ok().is_some_and(|chunk| {
        chunk == format!("{},{}", origin.0.x >> 4, origin.0.z >> 4)
    });
    if traced {
        eprintln!("RTRACE place {id} {:?}", origin.0);
    }
    TRACE_RANDOM.with(|trace| trace.set(traced));
    let started = std::env::var_os("PUMPKIN_AOT_TRACE").is_some().then(std::time::Instant::now);
    // A generation worker's: of low priority, so the server's tick goes on during it.
    let placed = pumpkin_hybrid_compat::aot::general_runtime::low_priority(|| reclaimable(module, || together(|| {
        let words = [
            feature,
            add(Object::GenLevel(world)),
            // The chunk generator: the features read none of it.
            add(Object::Inert),
            add(Object::Random(random)),
            add(Object::Pos(origin.0.x, origin.0.y, origin.0.z)),
        ];
        for class in module.exporters(FEATURE_PLACER, FEATURE_PLACER_DESCRIPTOR) {
            match module.call(&class, FEATURE_PLACER, FEATURE_PLACER_DESCRIPTOR, &words) {
                Ok((0, placed)) => return placed != 0,
                // Not this class's object.
                Ok((7, _)) => {}
                other => {
                    report(other, &(class, FEATURE_PLACER.to_owned(), FEATURE_PLACER_DESCRIPTOR.to_owned()));
                    return false;
                }
            }
        }
        false
    })));
    TRACE_RANDOM.with(|trace| trace.set(false));
    if let Some(started) = started
        && started.elapsed().as_millis() > 500
    {
        eprintln!("SLOWPLACE {id} {:?} {} ms", origin.0, started.elapsed().as_millis());
    }
    placed.unwrap_or(false)
}

/// The server, once it runs, for the hooks the engine calls without it.
static SERVER: OnceLock<std::sync::Weak<Server>> = OnceLock::new();

const NOISE_SETTINGS: &str = "net/minecraft/world/level/levelgen/NoiseGeneratorSettings";
const HEIGHTMAP: &str = "net/minecraft/world/level/levelgen/Heightmap";
const CHUNK_MAP: &str = "net/minecraft/server/level/ChunkMap";
/// Vanilla's heightmap types.
const HEIGHTMAP_TYPES: [&str; 6] = [
    "WORLD_SURFACE_WG",
    "WORLD_SURFACE",
    "OCEAN_FLOOR_WG",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
];

fn heightmap_type(name: &'static str) -> i64 {
    constant(Object::HeightmapType(name), |known| matches!(known, Object::HeightmapType(other) if *other == name))
}

/// What a mod's handlers change in world generation, once the initializers ran, as vanilla
/// reads it until a restart: `NoiseGeneratorSettings.oreVeinsEnabled()`, the predicate
/// `Heightmap`'s constructor gets for each type, and `ChunkMap.scheduleUnload`.
fn generation_hooks(
    module: &Arc<GeneralModule>,
    find: &dyn Fn(&str, &str) -> Option<ServerInjection>,
) -> Result<()> {
    use pumpkin_world::generation::code_hooks;
    if let Some(injection) = find(NOISE_SETTINGS, "oreVeinsEnabled") {
        let state = Rc::new(RefCell::new((false, 0)));
        // The settings object: the handlers read none of it.
        let words = [add(Object::Inert), add(Object::Returnable(state.clone()))];
        module
            .in_permanent_arena(|| run(module, &injection, &words))?
            .ok_or("NoiseGeneratorSettings.oreVeinsEnabled: el manejador falló")?;
        let (cancelled, value) = *state.borrow();
        if cancelled {
            println!("Mixins del servidor: vetas de mineral {}", if value != 0 { "activadas" } else { "desactivadas" });
            code_hooks::ORE_VEINS.set(value != 0).ok();
        }
    }
    if let Some(injection) = find(HEIGHTMAP, "<init>") {
        for name in HEIGHTMAP_TYPES {
            let words = [add(Object::Inert), heightmap_type(name)];
            let predicate = module
                .in_permanent_arena(|| run(module, &injection, &words))?
                .ok_or("Heightmap: el manejador falló")?;
            match argument(predicate) {
                Some(Object::OpaquePredicate(same)) if same == name => continue,
                None if predicate != 0 && name == "OCEAN_FLOOR_WG" => {}
                _ => {
                    return Err(format!("Heightmap: el predicado del mod para {name} queda fuera del contrato").into());
                }
            }
            // The mod's predicate over every block state, which nothing changes until a restart.
            let count = pumpkin_data::BlockStateId::total_count();
            let mut stops = Vec::with_capacity(count as usize);
            for id in 0..count {
                let id = pumpkin_data::RawBlockStateId::try_from(id)
                    .map_err(|_| "Heightmap: demasiados estados")?;
                let ran = reclaimable(module, || module.run_lambda(predicate, &[state(id)]))?;
                let Some(Ok((0, answer))) = ran else {
                    return Err(format!("Heightmap: el predicado del mod falló en el estado {id}").into());
                };
                stops.push(answer != 0);
            }
            println!(
                "Mixins del servidor: OCEAN_FLOOR_WG con el predicado del mod ({} de {count} estados)",
                stops.iter().filter(|stop| **stop).count()
            );
            code_hooks::OCEAN_FLOOR_WG.set(stops.into_boxed_slice()).ok();
        }
    }
    if let Some(injection) = find(CHUNK_MAP, "scheduleUnload") {
        let module = module.clone();
        code_hooks::CHUNK_UNLOAD
            .set(Box::new(move |dimension, pos| {
                let Some(server) = SERVER.get().and_then(std::sync::Weak::upgrade) else {
                    return;
                };
                let Some(world) = server
                    .worlds
                    .load()
                    .iter()
                    .find(|world| world.level.level_folder.dim_folder == dimension)
                    .cloned()
                else {
                    return;
                };
                let packed = i64::from(pos.x as u32) | (i64::from(pos.y as u32) << 32);
                // What the handler keeps (a level's targets) lives with the mod's statics.
                let ran = reclaimable(&module, || together(|| {
                    let words = [
                        add(Object::Inert),
                        packed,
                        add(Object::ChunkHolder(world.clone(), pos.x, pos.y)),
                        add(Object::Callback(Rc::new(Cell::new(false)))),
                    ];
                    run(&module, &injection, &words)
                }));
                if !matches!(ran, Ok(Some(_))) {
                    warn(&format!("ChunkMap.scheduleUnload: el manejador falló en {pos:?}"));
                }
            }))
            .map_err(|_| "ya hay un gancho de descarga de chunks")?;
    }
    Ok(())
}

/// Fabric's events once the server has its tags and levels: `TAGS_LOADED`, `SERVER_STARTING`,
/// each level's `LOAD`, then `SERVER_STARTED`.
pub(super) fn server_started(server: &Arc<pumpkin_core::server::Server>) {
    SERVER.set(Arc::downgrade(server)).ok();
    fire(Lifecycle::TagsLoaded, &|| vec![add(Object::Server(server.clone())), 0]);
    resources::run_server_reloaders();
    fire(Lifecycle::ServerStarting, &|| vec![add(Object::Server(server.clone()))]);
    // NeoForge: about to start, each level's load, then starting.
    neoforge::post(None, &neoforge::Event::Server(neoforge::SERVER_ABOUT_TO_START, server.clone()), false);
    neoforge::levels(server, neoforge::LEVEL_LOAD);
    neoforge::post(None, &neoforge::Event::Server(neoforge::SERVER_STARTING, server.clone()), false);
    for world in server.worlds.load().iter() {
        fire(Lifecycle::LevelLoad, &|| {
            vec![add(Object::Server(server.clone())), add(Object::World(world.clone()))]
        });
    }
    fire(Lifecycle::ServerStarted, &|| vec![add(Object::Server(server.clone()))]);
    neoforge::post(None, &neoforge::Event::Server(neoforge::SERVER_STARTED, server.clone()), false);
    neoforge::STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
    resources::close_archive();
    TAGS_SETTLED.store(true, std::sync::atomic::Ordering::Relaxed);
    // Some 28 MB: a mod's villages and ruins were 100 MB after a while of travelling.
    pumpkin_world::generation::structure::template::global_cache().limit_blocks(500_000);
}

/// Fabric's events as the server stops: `SERVER_STOPPING`, each level's `UNLOAD`, then
/// `SERVER_STOPPED`.
pub(super) fn server_stopped(server: &Arc<pumpkin_core::server::Server>) {
    fire(Lifecycle::ServerStopping, &|| vec![add(Object::Server(server.clone()))]);
    neoforge::post(None, &neoforge::Event::Server(neoforge::SERVER_STOPPING, server.clone()), false);
    neoforge::levels(server, neoforge::LEVEL_UNLOAD);
    for world in server.worlds.load().iter() {
        fire(Lifecycle::LevelUnload, &|| {
            vec![add(Object::Server(server.clone())), add(Object::World(world.clone()))]
        });
    }
    fire(Lifecycle::ServerStopped, &|| vec![add(Object::Server(server.clone()))]);
    neoforge::post(None, &neoforge::Event::Server(neoforge::SERVER_STOPPED, server.clone()), false);
    if let Some(module) = MODULE.get() {
        saved_data::save(module);
        engine_hooks::shutdown(module);
    }
    if (trace_on() || std::env::var_os("PUMPKIN_AOT_PROFILE").is_some())
        && let Some(used) = MODULE.get().and_then(|module| module.permanent_used())
    {
        eprintln!("PERMANENT {used} bytes");
        if std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
            for line in MODULE.get().map(|module| module.permanent_histogram()).unwrap_or_default() {
                eprintln!("ARENA {line}");
            }
        }
        let [reclaimed, whole, bytes, kept] = pumpkin_hybrid_compat::aot::general_runtime::reclaim_stats();
        eprintln!("RECLAIM {reclaimed} runs reclaimed but {kept} bytes, {whole} kept whole with {bytes} bytes");
        if let Some((holes, free, largest)) = MODULE.get().map(|module| module.free_holes()) {
            eprintln!("HOLES {holes} with {free} bytes, the largest {largest}");
        }
        let (calls, waited, max_wait, held, max_held) = pumpkin_hybrid_compat::aot::general_runtime::lock_stats();
        let constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
        eprintln!("CONSTANTS {} of {} bytes, most {:?}; {} asked for by another thread", constants.all.len(), size_of::<Constant>(), constants.most(), SHARED.load(std::sync::atomic::Ordering::Relaxed));
        drop(constants);
        eprintln!("LOCK {calls} outer calls, waited {waited} ms (max {max_wait} ms), held {held} ms (max {max_held} ms)");
        let mut slots: Vec<_> = SLOTS.lock().unwrap_or_else(PoisonError::into_inner).take().into_iter().flatten().collect();
        slots.sort_unstable_by_key(|&(_, (_, time))| std::cmp::Reverse(time));
        for (at, (calls, time)) in slots.into_iter().take(40) {
            let name = MODULE.get().and_then(|module| module.slot_at(at));
            eprintln!("SLOT {} ms, {calls} de {}", time.as_millis(), name.unwrap_or_default());
        }
        eprintln!(
            "CODE FEATURE BLOCKS {}",
            CODE_FEATURE_BLOCKS.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
}

/// Each vanilla dimension type's bottom and height when the mod's `DimensionType` handlers
/// change them.
static DIMENSION_RANGES: OnceLock<Vec<(String, Option<i32>, Option<i32>)>> = OnceLock::new();

/// Vanilla's `argument.dimension.invalid`.
static INVALID_DIMENSION: CommandErrorType<1> =
    CommandErrorType::new("argument.dimension.invalid", "argument.dimension.invalid");

/// The vanilla dimension types, whose range the handlers of `DimensionType` may change.
const DIMENSION_TYPES: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];

/// A server object of the current call, or a constant of the process.
#[derive(Clone)]
enum Object {
    World(Arc<World>),
    /// A level's light of one kind: whether the sky's.
    Light(Arc<World>, bool),
    Server(Arc<Server>),
    Block(&'static Block),
    State(pumpkin_data::RawBlockStateId),
    Pos(i32, i32, i32),
    Direction(BlockDirection),
    /// `Direction.Axis`: 0 for x, 1 for y, 2 for z.
    Axis(u8),
    /// A `Direction.Plane` by its ordinal (horizontal, vertical) and a `Direction.AxisDirection`
    /// (whether positive).
    Plane(u8),
    /// A level's `DimensionType`, read from its dimension.
    LevelDimension(Arc<World>),
    /// A `Vec3`.
    Vec3(f64, f64, f64),
    /// `NormalNoise.createParity`'s parameters, the noise they make with a random, and a random
    /// a mod made (`new LegacyRandomSource(seed)`).
    NoiseParams(i32, Rc<[f64]>),
    Noise(Rc<pumpkin_util::noise::perlin::NormalNoise>),
    OwnedRandom(Rc<RefCell<RandomGenerator>>),
    AxisDirection(bool),
    /// A dimension's `ResourceKey`.
    Key(String),
    /// The server's `LevelStorageAccess`, at the world's folder.
    Storage(PathBuf),
    LevelRoot,
    /// A `LevelResource` under the level's folder, by its name there.
    LevelResource(&'static str),
    /// `EntityArgument.{player,players,entity,entities}()`.
    EntityArgType(EntityArgumentType),
    /// An `EntitySelector` a running command was given.
    Selector(*const pumpkin_core::command::argument_types::entity_selector::EntitySelector),
    /// A player's `Inventory`, and its `inventoryMenu`.
    Inventory(Arc<Player>),
    InventoryMenu(Arc<Player>),
    /// A mod's `DeferredRegister` and the holder of one of its entries, a
    /// `BlockBehaviour.Properties`, a `Block` made of them, a `MapColor`, a `SoundType`, and a
    /// colour collection of `Blocks` (`WOOL`).
    DeferredRegister(usize),
    DeferredHolder(usize, usize),
    BlockProperties(usize),
    ModBlock(usize),
    MapColor(u8),
    SoundType(&'static str),
    ColorCollection(String),
    /// A `DyeColor`, by its ordinal in `deferred::DYE_COLORS`.
    DyeColor(u8),
    /// A state `Property` of a mod's block: its name and values in order.
    ModProperty(String, Vec<String>, Option<String>),
    /// The `StateDefinition.Builder` of a mod's block, by its `deferred::BLOCKS` index.
    StateBuilder(usize),
    /// A state of a mod's block before it is registered: its values.
    ModState(usize, Vec<(String, String)>),
    /// A block entity of the engine's own, as a campfire's.
    EngineBlockEntity(Arc<dyn pumpkin_core::block::entities::BlockEntity>, Arc<World>),
    /// A mod's `BlockEntityType` and block entity, by their `deferred` indices.
    ModBlockEntityType(usize),
    /// A mod's `EntityType.Builder` and the `EntityType` it built, by their `entities` index.
    ModEntityTypeBuilder(usize),
    ModEntityType(usize),
    /// Width, height, eye height and whether they are fixed.
    EntityDimensions(f32, f32, f32, bool),
    /// `UniformInt.of(min, max)`.
    UniformInt(i32, i32),
    /// An `AttributeSupplier.Builder` (by `entities` index) and an attribute, by key.
    AttributeBuilder(usize),
    Attribute(String),
    /// An iterator the server made over its own entries, by `items` index.
    HostIterator(usize),
    /// A hosted class's `Class`, by name.
    HostedClass(String),
    /// An entity data slot: its class and index within it.
    DataAccessor(String, usize),
    /// `PayloadTypeRegistry.playS2C()` (true) or `playC2S()`, and `CustomPacketPayload$Type`.
    PayloadRegistry(bool),
    PayloadType(String),
    PackType(bool),
    ResourceManagerHelper(bool),
    ResourceManager,
    PackResource(PathBuf, String),
    PreparationBarrier,
    ProfilerFiller,
    Activity(String),
    /// A point of interest's type: its matching states (the module's set), tickets and range.
    PoiType(i64, i32, i32),
    /// A mod's villager profession, by name.
    ModProfession(String),
    /// A `Stat`: its type and the number of its value.
    Stat(pumpkin_data::statistic::StatisticCategory, i32),
    StatType(pumpkin_data::statistic::StatisticCategory),
    /// The holder of an advancement.
    Advancement(&'static pumpkin_data::Advancement),
    /// `ServerAdvancementManager`.
    Advancements,
    /// Whether a player has done one.
    AdvancementProgress(bool),
    /// The holder of a mob effect, by its key.
    Effect(String),
    /// A `MobEffectInstance`: its effect's `MobEffects` field, duration and amplifier.
    EffectInstance(String, i32, i32),
    /// A `BlockParticleOption`: its type's field and the block state it shows.
    BlockParticle(String, pumpkin_data::RawBlockStateId),
    /// A text's `Style`, its events, their `Action`s and its contents.
    TextStyle(Box<pumpkin_util::text::style::Style>),
    Click(Box<pumpkin_util::text::click::ClickEvent>),
    Hover(Box<pumpkin_util::text::hover::HoverEvent>),
    TextAction(String),
    TextContents(String),
    TextColor(i32),
    PlayerList(Arc<Server>),
    /// An object of a mod's class over a server class no model serves, by `hosted_objects` index.
    Hosted(usize),
    /// A menu type a mod registers, by name.
    ModMenuType(String),
    /// `DispenserBlock.DISPENSER_REGISTRY`, which keeps nothing here.
    DispenserBehaviors,
    /// `BlockSource`: a dispenser giving out an item.
    Dispenser(Arc<World>, BlockPos),
    /// A `CompletableFuture` of the module's (`futures`).
    ModFuture(Rc<RefCell<futures::Future>>),
    /// A loot table, pool, entry or number under construction, as its JSON; `LootParams` and
    /// one of `LootContextParams` by its field.
    Loot(Rc<RefCell<serde_json::Value>>),
    LootParams(Rc<RefCell<loot::Params>>),
    LootParam(String),
    /// Who runs a command the mod sends: a player or the server.
    Runner(Option<Arc<Player>>),
    /// The members of a registry's tag, as their holders.
    Holders(Rc<Vec<Object>>),
    ModBlockEntity(usize),
    /// A `BlockItem` (or a mod's subclass) a `DeferredRegister` supplier made: its block and
    /// stack size.
    ModBlockItem(String, u8),
    /// A `Codec` the host models (`deferred::CodecModel`), a `Dynamic` of an NBT value, and the
    /// value a `DataResult` holds (`None` for an error).
    ModCodec(usize),
    Dynamic(pumpkin_nbt::tag::NbtTag),
    ModDataResult(Option<Box<Object>>),
    /// The `ValueInput` a block entity loads from and the `ValueOutput` it saves to.
    ValueInput(pumpkin_nbt::compound::NbtCompound),
    ValueOutput(usize),
    /// Forge's `EventBus` of an event class, in a mod's bus group or the game's (`None`).
    ForgeBus(Option<usize>, Arc<str>),
    /// An `EquipmentSlot` by vanilla's constant name.
    Equipment(&'static str),
    Path(PathBuf),
    Reader(Rc<RefCell<VecDeque<String>>>),
    Writer(Rc<RefCell<(PathBuf, String)>>),
    ReplaceExisting,
    NoFollowLinks,
    ChunkStatusFull,
    Chunk(Arc<World>, i32, i32),
    Section(Arc<World>, i32, i32, i32),
    /// The advancements' `BlockPredicate`, its builder, and the `StatePropertiesPredicate` it takes.
    BlockCheck(Rc<RefCell<blocks::Check>>),
    /// `RedstoneWireBlock.POWER`.
    Power,
    /// A `BlockStateProperties` property by its key, read and set on Pumpkin's states.
    StateProperty(&'static str),
    /// `InstantNeighborUpdater` of a level.
    Updater(Arc<World>),
    Callback(Rc<Cell<bool>>),
    /// A mod's logger, which writes to the server's log.
    Logger,
    /// `Commands`, the dispatcher it registers in, and Brigadier's builders, nodes and types.
    Commands,
    Dispatcher,
    Builder(Rc<RefCell<Node>>),
    WordType,
    /// Brigadier's quotable/greedy strings, bool, float, vec3, item, identifier, and block types.
    PhraseType,
    GreedyPhraseType,
    BoolType,
    Vec3Type,
    ItemType,
    IdentifierType,
    FloatType(f32, f32),
    BlockStateType,
    BlockPosType,
    IntRangeType,
    HexColorType,
    TeamColorType,
    CommandNode(Rc<RefCell<Node>>),
    /// A `DynamicCommandExceptionType`, which a command's static keeps, with the target of its
    /// message function.
    ExceptionType(Option<Target>),
    /// An item entity lent for a hook's call.
    ItemEntity(*const pumpkin_core::entity::item::ItemEntity),
    /// A `CompoundTag`, which the objects that read it share.
    Compound(Rc<RefCell<pumpkin_nbt::compound::NbtCompound>>),
    /// A `ListTag` and a `LongArrayTag`.
    ListTag(Rc<RefCell<Vec<pumpkin_nbt::tag::NbtTag>>>),
    /// Any other tag, which never changes.
    Nbt(pumpkin_nbt::tag::NbtTag),
    LongArray(Rc<[i64]>),
    /// An iterator over a `ListTag`'s elements: the list's copy and the next index.
    TagIterator(Rc<RefCell<(Vec<pumpkin_nbt::tag::NbtTag>, usize)>>),
    /// `CompoundTag.CODEC`; then, as a mod's `RecordCodecBuilder` function builds its codec, a
    /// field of it, the field with its getter, the fields, and the fields with the function
    /// that makes the record of their values.
    CompoundCodec,
    CompoundField(Rc<str>),
    RecordField(Rc<str>, i64),
    RecordFields(Rc<Vec<(Rc<str>, i64)>>),
    RecordShape(Rc<Vec<(Rc<str>, i64)>>, i64),
    /// The `SerializableChunkData` of a chunk being saved, with its structure data.
    ChunkSave(Rc<RefCell<pumpkin_nbt::compound::NbtCompound>>),
    /// A `BlockHitResult` on a block.
    Hit(i32, i32, i32),
    /// The `Holder` of an item, with the item's object.
    ItemHolder(i64),
    /// The components a stack's constructor handler sets, in order, with their values.
    ComponentPatch(Rc<RefCell<Vec<(pumpkin_data::data_component::DataComponent, i64)>>>),
    /// A vanilla `DataComponentType` of `DataComponents`.
    VanillaComponent(pumpkin_data::data_component::DataComponent),
    /// A `SimpleCommandExceptionType` (vanilla constant or mod-created), with its message.
    SimpleExceptionType(String),
    /// A `CommandSyntaxException` the mod made, with its message.
    SyntaxError(String),
    /// Brigadier's `IntegerArgumentType` with its bounds, and `DimensionArgument`.
    IntegerType(i32, i32),
    DimensionType,
    /// A `CallbackInfoReturnable`: whether it was cancelled and the value it was given.
    Returnable(Rc<RefCell<(bool, i64)>>),
    /// An `Identifier`.
    Identifier(String),
    /// Fabric API's `CommandRegistrationCallback.EVENT`, Fabric Loader and a mod's
    /// entrypoint object.
    CommandEvent,
    /// One of Fabric API's lifecycle events, as `Lifecycle` names it.
    LifecycleEvent(Lifecycle),
    /// NeoForge: a mod's event bus (by index) or the game's (`None`), a mod's container, a
    /// `Dist` (whether the client's), an `EventPriority` and an event the host posts.
    NeoBus(Option<usize>),
    NeoContainer(String),
    NeoDist(bool),
    NeoPriority(usize),
    NeoEvent(neoforge::Posted),
    Loader,
    /// Fabric's `EnvType`: `true` for `CLIENT`.
    EnvType(bool),
    Entrypoint,
    /// `Commands.CommandSelection`.
    Selection,
    /// A Minecraft `DimensionType`, whose handlers read no field of it.
    Dimension,
    /// A `FileReader`: the file's UTF-16 units and the next one.
    Chars(Rc<RefCell<(Vec<u16>, usize)>>),
    /// The context and source of the command running: valid while its call runs.
    Context(*const CommandContext<'static>),
    Source(*const CommandSource),
    Permissions(*const CommandSource),
    /// `Commands.LEVEL_*` and the predicate `Commands.hasPermission` makes of one, by level.
    PermissionCheck(u8),
    PermissionPredicate(u8),
    /// `Permission.HasCommandLevel`, by vanilla's level.
    Permission(u8),
    Text(texts::Text),
    /// The suggestions of a `SuggestionsBuilder`: what was typed, lowercase, and the matches.
    Suggestions(Rc<RefCell<(String, Vec<String>)>>),
    Future,
    /// An End city's layout, redirected: the structure, its template manager, the structure's
    /// random (valid while the layout runs), the generation context and its height accessor,
    /// by the dimension's highest block, a piece with its settings, box and template, and
    /// DataFixerUpper's `Pair`. The pieces go to a module list.
    EndCityStructure,
    TemplateManager,
    Rotation(Rotation),
    Random(*mut RandomGenerator),
    GenerationContext(i32),
    HeightAccessor(i32),
    CityPiece(Rc<RefCell<end_city::CityPiece>>),
    PlaceSettings(Rotation),
    Box(BlockBox),
    Template,
    Pair(i64, i64),
    /// `System.out`, which prints to the server's output, and `StandardOpenOption.APPEND`.
    StdOut,
    Append,
    /// Forge Config API Port's NeoForge config: a spec's builder and the spec, by index, a
    /// value of it by its path, `ConfigRegistry.INSTANCE`, a `ModConfig.Type` and the
    /// `ModConfig` that `register` returns.
    ConfigBuilder(usize),
    ConfigSpec(usize),
    ConfigValue(usize, &'static [String]),
    ConfigRegistry,
    ConfigType(&'static str),
    ModConfig,
    /// A data component type a mod builds, by index, its codecs, `Unit.INSTANCE` and a
    /// vanilla registry by name.
    ComponentBuilder(usize),
    ComponentType(usize),
    Codec(components::Codec),
    StreamCodec(components::Stream),
    UnitValue,
    BuiltInRegistry(&'static str),
    /// A codec with the mod's validator, and the `DataResult` a validator returns.
    ValidatedCodec(components::Codec, i64),
    DataResult(bool),
    /// A registry's key (`Registries.ITEM`), its holder in the root registry, a key in a
    /// registry, `Item.Properties` and an item of a mod's class, by index, and what the server
    /// ignores (creative tabs, text styles).
    RegistryKey(&'static str),
    Holder(&'static str),
    ResourceKey(String),
    /// Fabric API's biome modifications: one a mod created, a phase, a selector, a
    /// `GenerationStep.Decoration` by ordinal, and the contexts a modifier gets for a biome.
    BiomeModification(usize),
    Phase(usize),
    BiomeSelector(biome_modifications::Selector),
    Step(usize),
    BiomeSelection(u8),
    BiomeModificationContext(u8),
    GenerationSettings(u8),
    /// `PlacementUtils.inlinePlaced(feature)` of a code mod's feature object, unplaced.
    InlinePlaced(i64),
    /// What a 1.21.1 mod's feature makes of Minecraft's worldgen classes.
    FeaturePart(Rc<features::Part>),
    /// A biome, its generation settings, one step's placed features (as their ids), a placed
    /// feature's holder and the placed feature.
    Biome(u8),
    BiomeSettings(u8),
    FeatureSet(Rc<Vec<String>>),
    PlacedHolder(String),
    Placed(String),
    /// The server's `RegistryAccess`, which the handlers given one read nothing of.
    RegistryAccess,
    /// A fluid.
    Fluid(&'static pumpkin_data::fluid::Fluid),
    /// A block state's `FluidState`, by its fluid: the source for a source or a waterlogged
    /// block, the flowing one for a level, empty for none.
    FluidState(&'static pumpkin_data::fluid::Fluid),
    /// A vanilla or registered item.
    Item(&'static pumpkin_data::item::Item),
    /// A vanilla `Heightmap.Types` and the predicate its `isOpaque()` gives.
    HeightmapType(&'static str),
    OpaquePredicate(&'static str),
    /// A level's `SavedDataStorage`, and the codec `RecordCodecBuilder.create` makes of the
    /// mod's function.
    DataStorage(Arc<World>),
    RecordCodec(i64),
    /// A `ChunkPos`.
    ChunkPos(i32, i32),
    /// A chunk's `ChunkHolder` as it unloads.
    ChunkHolder(Arc<World>, i32, i32),
    /// The generation region a code mod's feature is placed in, as its `WorldGenLevel`: valid
    /// while the placement runs.
    GenLevel(*mut (dyn pumpkin_world::generation::feature::configured_features::FeatureWorld + 'static)),
    /// A nest being generated there, and its occupants so far.
    GenHive(
        *mut (dyn pumpkin_world::generation::feature::configured_features::FeatureWorld + 'static),
        BlockPos,
        Rc<RefCell<Vec<pumpkin_nbt::tag::NbtTag>>>,
    ),
    /// `Shapes.block()`, the full block's shape, and an `AABB`'s bounds.
    FullShape,
    /// A shape of boxes, in blocks: `Block.box(...)`, `Shapes.or(...)`.
    Shape(Vec<[f64; 6]>),
    Aabb([f64; 6]),
    /// `MapCodec.unit(supplier)` of a code mod's feature type.
    UnitCodec(i64),
    /// A block tag's `HolderSet.Named`, by the blocks' ids, and a block's `Holder`.
    BlockTag(Rc<Vec<u16>>),
    BlockHolder(&'static Block),
    /// A biome tag's holder set, by the biomes' ids, and a biome's holder.
    BiomeTag(Rc<Vec<u8>>),
    BiomeHolder(u8),
    /// A side of a sign, by whether it glows.
    SignText(bool),
    /// A structure, which is its own holder and start.
    Structure(StructureKeys),
    /// A type of point of interest's holder, by its key.
    PoiHolder(String),
    /// A damage type's holder, by its key.
    DamageHolder(String),
    /// An enchantment's holder.
    EnchantmentHolder(&'static pumpkin_data::Enchantment),
    /// A `TagKey`: its registry and identifier.
    Tag(&'static str, String),
    ItemProperties(usize),
    /// A `FoodProperties`, or its builder.
    Food(items::Food),
    ModItem(usize),
    Inert,
    /// A player that left, by UUID and entity id.
    Left(uuid::Uuid, i32),
    /// What an item's `use` sees: the player, a hand and the stack in it, a stack of the call,
    /// the level's random, a sound and its source, an orb to add and what `use` returned.
    Player(Arc<Player>),
    /// A player's connection: its packet listener, its `Connection`, its packet sender and the
    /// context of a payload it sent.
    Connection(Arc<Player>),
    /// A Bukkit plugin's `main` object, by its index in load order.
    BukkitPlugin(usize),
    BukkitServer,
    BukkitManager,
    /// A command of a plugin's `plugin.yml`: the plugin's index and the command's.
    BukkitCommand(usize, usize),
    /// A `ConfigurationSection`: its document and its path in it.
    BukkitConfig(Arc<bukkit::ConfigDoc>, Arc<str>),
    BukkitLogger(usize),
    /// A `Location`: its level, position, yaw and pitch.
    BukkitLocation(Option<Arc<World>>, f64, f64, f64, f32, f32),
    BukkitConsole,
    /// A collection the platform returns, as `getKeys`' set: the module iterates it through
    /// the server.
    BukkitCollection(Rc<Vec<bukkit::Item>>),
    BukkitIterator(Rc<RefCell<(Rc<Vec<bukkit::Item>>, usize)>>),
    BukkitEvent(Rc<bukkit::Posted>),
    BukkitScheduler,
    BukkitTask(u64),
    /// A configuration's `options()`.
    BukkitOptions(Arc<bukkit::ConfigDoc>),
    /// A `World.Environment` by its ordinal.
    BukkitEnvironment(u8),
    /// A plugin's `PluginDescriptionFile`, by the plugin's index.
    BukkitDescription(usize),
    BukkitPermission(Arc<pumpkin_hybrid_compat::aot::PermissionSpec>),
    BukkitPermissionDefault(pumpkin_hybrid_compat::aot::PermissionDefault),
    /// A `DataResult` / `Codec` / `ItemPredicate` bridge for 1.21.1 JSON adapters.
    ItemPredicate(items::ItemPredicateSpec),
    /// A predicate's `HolderSet` of items, and one of its holders, by the item's id.
    ItemSet(items::ItemPredicateSpec),
    /// A recipe's `Ingredient`: items and tags, none for `EMPTY`.
    Ingredient(items::ItemPredicateSpec),
    SetHolder(u16),
    /// What a flower, by its item's id, gives a suspicious stew.
    StewEffects(u16),
    ItemPredicateBuilder(Rc<RefCell<items::ItemPredicateSpec>>),
    /// A completed `CompletableFuture` and its value.
    BukkitFuture(i64),
    /// An Adventure component, colour, decoration, click event and serializer.
    Adventure(TextComponent),
    /// A codec no model serves (`inert_codec`).
    InertCodec,
    /// A constant of a server class that no model serves (`Class.FIELD`, as
    /// `NoteBlockInstrument.BASEDRUM`), by class and field: one object each, so `==` holds.
    ServerConstant(String, String),
    /// GraalVM's polyglot objects: a script's context, its values and their builders.
    Polyglot(polyglot::Polyglot),
    AdventureColour(adventure::Colour),
    AdventureDecoration(usize),
    AdventureClick(pumpkin_util::text::click::ClickEvent),
    AdventureSerializer(String),
    /// An entity other than a player, as an event names it.
    Entity(Arc<dyn pumpkin_core::entity::EntityBase>),
    /// A player's `Abilities`, `FoodData`, `GameProfile` or game mode, by which it is.
    PlayerPart(&'static str, Arc<Player>),
    /// A `Charset` by its name; the server reads and writes UTF-8 whichever a mod names.
    Charset(&'static str),
    /// An entity's `EntityType`.
    EntityType(&'static pumpkin_data::entity::EntityType),
    Hand(Hand),
    /// What a player holds, by the inventory slot it was in: it stays itself across calls, and
    /// another slot's is another stack.
    HandStack(Arc<Player>, usize),
    Stack(Rc<RefCell<ItemStack>>),
    LevelRandom,
    Sound(Sound),
    SoundEvent(String),
    SoundSource,
    Orb(Arc<World>, Vector3<f64>, i32),
    UseResult(items::UseResult),
    /// An anvil at `createResult`'s return, its inputs, result and cost.
    Anvil(Rc<RefCell<items::Anvil>>),
    AnvilInputs(Rc<RefCell<items::Anvil>>),
    AnvilResult(Rc<RefCell<items::Anvil>>),
    AnvilCost(Rc<RefCell<items::Anvil>>),
    /// Fabric API's `ServerEntityEvents.ENTITY_LOAD` and a `ChatFormatting` colour, by index.
    EntityLoadEvent,
    Formatting(u8),
}

/// What a Brigadier node takes: its literal, or an argument of these types.
#[derive(Clone, Copy, Default)]
enum Kind {
    #[default]
    Literal,
    Word,
    /// `StringArgumentType.string()` / `greedyString()` and `BoolArgumentType.bool()`.
    Phrase,
    GreedyPhrase,
    Bool,
    Vec3,
    ItemStack,
    Identifier,
    Integer(i32, i32),
    Float(f32, f32),
    Dimension,
    /// `BlockStateArgument.block(context)` and `BlockPosArgument.blockPos()`.
    BlockState,
    BlockPos,
    /// `new RangeArgument.Ints()`, `HexColorArgument.hexColor()` and `TeamColorArgument.teamColor()`.
    IntRange,
    HexColor,
    TeamColor,
    /// `EntityArgument.{player,players,entity,entities}()`.
    Entity(EntityArgumentType),
    /// A mod's own `ArgumentType`, an object of the module.
    Mod(i64),
}

/// A Brigadier node the mod builds, with its lambdas' targets.
#[derive(Default)]
struct Node {
    name: String,
    argument: Kind,
    requires: Option<RequirementCall>,
    requires_word: Option<i64>,
    /// `requires(Commands.hasPermission(check))`: vanilla's permission level.
    level: Option<u8>,
    executes: Option<Call>,
    executes_word: Option<i64>,
    suggests: Option<Call>,
    children: Vec<Rc<RefCell<Node>>>,
}

/// A node as the server keeps it once the registering call has ended.
struct Spec {
    name: String,
    argument: Kind,
    requires: Option<RequirementCall>,
    level: Option<u8>,
    executes: Option<Call>,
    suggests: Option<Call>,
    children: Vec<Spec>,
}

impl Spec {
    fn of(node: &Node) -> Self {
        Self {
            name: node.name.clone(),
            argument: node.argument,
            requires: node.requires.clone(),
            level: node.level,
            executes: node.executes.clone(),
            suggests: node.suggests.clone(),
            children: node
                .children
                .iter()
                .map(|child| Self::of(&child.borrow()))
                .collect(),
        }
    }
}

/// Takes a player that left, whom a creature may still remember, out of the objects the module may keep, so its data is freed.
fn forget_player(player: &Arc<Player>) {
    for known in &mut CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner).all {
        if matches!(&known.0, Object::Player(other) | Object::Connection(other) if Arc::ptr_eq(other, player)) {
            known.0 = Object::Left(player.gameprofile.id, player.living_entity.entity.entity_id);
        }
    }
}

/// An entity's UUID, also a player's that left: a mod may still save something of theirs.
fn uuid_of(entity: &Object) -> Option<uuid::Uuid> {
    match entity {
        Object::Player(player) => Some(player.gameprofile.id),
        Object::Entity(entity) => Some(entity.get_entity().entity_uuid),
        Object::Left(id, _) => Some(*id),
        _ => None,
    }
}

// SAFETY: only constants (blocks, states, directions, axes, keys) and the `lasting` objects
// enter the process table, and none of them holds a pointer into a call; those with an `Rc`
// (stacks, NBT, texts) are used only under the module's lock.
struct Constant(Object, u64);
unsafe impl Send for Constant {}

/// Handles from here are constants of the process; below, objects of the current call.
const CONSTANT: u64 = 1 << 32;
/// The run of a free place, which is no `Object::Inert` a mod may be given.
const VACANT: u64 = u64::MAX;

static CONSTANTS: Mutex<Constants> = Mutex::new(Constants { all: Vec::new(), free: Vec::new() });
/// The common constants another thread asked for while the run that added them went on.
static SHARED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The constants by their handle, each with the reclaimable run that added it (0 for one that
/// stays), and the places given back, which the next ones take.
struct Constants {
    all: Vec<Constant>,
    free: Vec<usize>,
}

impl Constants {
    /// The kinds there are most of.
    fn most(&self) -> Vec<(std::mem::Discriminant<Object>, usize)> {
        let mut kinds: HashMap<_, usize> = HashMap::new();
        for Constant(object, _) in &self.all {
            *kinds.entry(std::mem::discriminant(object)).or_default() += 1;
        }
        let mut kinds: Vec<_> = kinds.into_iter().collect();
        kinds.sort_unstable_by_key(|&(_, count)| std::cmp::Reverse(count));
        kinds.truncate(8);
        kinds
    }

    fn push(&mut self, object: Object) -> usize {
        let run = RUN.get();
        let at = if let Some(at) = self.free.pop() {
            self.all[at] = Constant(object, run);
            at
        } else {
            self.all.push(Constant(object, run));
            if self.all.len() == 1 << 17 && std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some() {
                eprintln!("MANY CONSTANTS, most {:?}", self.most());
                trace_last_calls();
            }
            self.all.len() - 1
        };
        if run != 0 {
            ADDED.with(|added| added.borrow_mut().push(at));
        }
        at
    }

    /// The constant at `at`, if it is still what `same` tells. It stays when another run added
    /// it: this thread's server objects are not that run's to look through.
    fn found(&mut self, at: usize, same: impl Fn(&Object) -> bool) -> bool {
        let Some(known) = self.all.get_mut(at).filter(|known| known.1 != VACANT && same(&known.0)) else { return false };
        if known.1 != 0 && known.1 != RUN.get() {
            known.1 = 0;
            SHARED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        true
    }

    fn vacate(&mut self, at: usize) {
        static POISON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("PUMPKIN_AOT_POISON").is_some());
        self.all[at] = Constant(Object::Inert, VACANT);
        // Never used again when looking for who still has it (`get`).
        if !*POISON {
            self.free.push(at);
        }
    }

    /// Gives back what this thread's run added and is not `kept`.
    fn give_back(&mut self, kept: impl Fn(usize) -> bool) {
        for at in ADDED.with(RefCell::take) {
            if self.all[at].1 != RUN.get() {
                continue;
            }
            if kept(at) {
                self.all[at].1 = 0;
            } else {
                self.vacate(at);
            }
        }
    }
}

thread_local! {
    /// This thread's reclaimable run, 0 outside one, and the constants it added.
    static RUN: Cell<u64> = const { Cell::new(0) };
    static ADDED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static SCOPE: RefCell<Vec<Object>> = const { RefCell::new(Vec::new()) };
    /// Nested calls of the module on this thread: the scope ends with the outer one.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// The `wireHandler` field the mixin adds to each level, made in this outer call.
    static FIELDS: RefCell<HashMap<usize, i64>> = RefCell::new(HashMap::new());
    /// The command trees a handler registered on the dispatcher in this call.
    static REGISTERED: RefCell<Vec<Spec>> = const { RefCell::new(Vec::new()) };
}

fn add(object: Object) -> i64 {
    if let Some(handle) = coded(&object) {
        return wrap(handle);
    }
    if let Some(word) = values::of_server(&object) {
        return word;
    }
    // Vanilla's one empty stack, which codecs and synched data compare by identity.
    if let Object::Stack(stack) = &object
        && stack.try_borrow().is_ok_and(|stack| stack.is_empty())
    {
        return constant(object, |known| matches!(known, Object::Stack(other) if other.borrow().is_empty()));
    }
    // A block state is one object, and one a feature's configuration keeps lasts.
    if let &Object::State(id) = &object {
        return state(id);
    }
    // A mod's block is one object, which its classes compare by identity.
    if let &Object::ModBlock(index) = &object {
        return constant(object, |known| matches!(known, Object::ModBlock(other) if *other == index));
    }
    // In the permanent arena a static may keep the object, as a config's `File`: it lasts.
    if pumpkin_hybrid_compat::aot::general_runtime::in_permanent() && lasting(&object) {
        // A level or the server is one object, as Java's: identity-stable, so a mod's map
        // keyed by the level finds it again, and events run each tick add nothing.
        match &object {
            Object::World(world) => {
                let world = world.clone();
                return constant(object, |known| matches!(known, Object::World(other) if Arc::ptr_eq(other, &world)));
            }
            Object::Server(server) => {
                let server = server.clone();
                return constant(object, |known| matches!(known, Object::Server(other) if Arc::ptr_eq(other, &server)));
            }
            // Positions are values: one object for each, so a placement's thousands of them
            // do not each stay.
            &Object::Pos(x, y, z) => {
                return constant(object, |known| matches!(known, &Object::Pos(a, b, c) if (a, b, c) == (x, y, z)));
            }
            &Object::ChunkPos(x, z) => {
                return constant(object, |known| matches!(known, &Object::ChunkPos(a, b) if (a, b) == (x, z)));
            }
            // Players and entities too, which a mod's maps keep.
            // shortcut: an entity a mod saw stays in memory when it is gone; drop it with the
            // module's collector, when it has one.
            Object::Player(player) => {
                let player = player.clone();
                return constant(object, |known| matches!(known, Object::Player(other) if Arc::ptr_eq(other, &player)));
            }
            // The slots of a menu keep it.
            Object::Inventory(player) => {
                let player = player.clone();
                return constant(object, |known| matches!(known, Object::Inventory(other) if Arc::ptr_eq(other, &player)));
            }
            // What a creature reads each tick, one object for each.
            &Object::FluidState(fluid) => {
                return constant(object, |known| matches!(known, Object::FluidState(other) if other.id == fluid.id));
            }
            &Object::BlockHolder(block) => {
                return constant(object, |known| matches!(known, Object::BlockHolder(other) if other.id == block.id));
            }
            &Object::ItemHolder(item) => {
                return constant(object, |known| matches!(known, Object::ItemHolder(other) if *other == item));
            }
            // Values, which species' data names by the hundred thousand.
            Object::Identifier(id) => {
                let id = id.clone();
                return constant(object, |known| matches!(known, Object::Identifier(other) if *other == id));
            }
            // As Java's, whose keys are interned: spawn pools ask for the same ones again and again.
            Object::ResourceKey(id) => {
                let id = id.clone();
                return constant(object, |known| matches!(known, Object::ResourceKey(other) if *other == id));
            }
            // A block's tags are asked for one by one, millions of times by a placement.
            Object::Tag(registry, id) => {
                let (registry, id) = (*registry, id.clone());
                return constant(object, |known| matches!(known, Object::Tag(other, of) if *other == registry && *of == id));
            }
            Object::LevelRandom => return constant(object, |known| matches!(known, Object::LevelRandom)),
            Object::RegistryAccess => return constant(object, |known| matches!(known, Object::RegistryAccess)),
            &Object::BiomeHolder(id) => {
                return constant(object, |known| matches!(known, Object::BiomeHolder(other) if *other == id));
            }
            &Object::Structure(key) => {
                return constant(object, |known| matches!(known, Object::Structure(other) if *other == key));
            }
            Object::LevelDimension(world) => {
                let world = world.clone();
                return constant(object, |known| matches!(known, Object::LevelDimension(other) if Arc::ptr_eq(other, &world)));
            }
            Object::Light(world, sky) => {
                let (world, sky) = (world.clone(), *sky);
                return constant(object, |known| matches!(known, Object::Light(other, of) if *of == sky && Arc::ptr_eq(other, &world)));
            }
            Object::Entity(entity) => {
                let id = entity.get_entity().entity_uuid;
                return constant(object, |known| matches!(known, Object::Entity(other) if other.get_entity().entity_uuid == id));
            }
            _ => {}
        }
        // One that holds the module's words needs no `retain`: a reclaimed run drops the
        // constants it added with the objects they hold.
        let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
        return wrap(CONSTANT + constants.push(object) as u64);
    }
    // A static that keeps one of these would later read another call's object: the trace names
    // each kind once.
    if trace_on() && pumpkin_hybrid_compat::aot::general_runtime::in_permanent() {
        static NAMED: Mutex<Vec<std::mem::Discriminant<Object>>> = Mutex::new(Vec::new());
        let kind = std::mem::discriminant(&object);
        let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
        if !named.contains(&kind) {
            eprintln!("PASAJERO {kind:?}");
            named.push(kind);
        }
    }
    SCOPE.with(|scope| {
        let mut scope = scope.borrow_mut();
        scope.push(object);
        wrap(scope.len() as u64)
    })
}

/// The objects a static may keep, which hold no state of one call.
fn lasting(object: &Object) -> bool {
    matches!(
        object,
        Object::World(_)
            | Object::Server(_)
            | Object::Player(_)
            | Object::Inventory(_)
            | Object::Entity(_)
            | Object::PlayerPart(..)
            | Object::Connection(_)
            | Object::PlayerList(_)
            | Object::BiomeHolder(_)
            | Object::PoiHolder(_)
            | Object::DamageHolder(_)
            | Object::EnchantmentHolder(_)
            | Object::UniformInt(..)
            | Object::NeoBus(_)
            | Object::NeoContainer(_)
            | Object::NeoDist(_)
            | Object::NeoPriority(_)
            | Object::Pos(..)
            | Object::Path(_)
            | Object::Storage(_)
            | Object::Identifier(_)
            | Object::Text(_)
            | Object::TextStyle(_)
            | Object::Click(_)
            | Object::Hover(_)
            | Object::TextAction(_)
            | Object::TextContents(_)
            | Object::TextColor(_)
            | Object::SyntaxError(_)
            | Object::SimpleExceptionType(_)
            | Object::IntegerType(..)
            | Object::DimensionType
            | Object::WordType
            | Object::Pair(..)
            | Object::Box(_)
            | Object::ConfigBuilder(_)
            | Object::ConfigSpec(_)
            | Object::ConfigValue(..)
            | Object::ModConfig
            | Object::ComponentBuilder(_)
            | Object::ComponentType(_)
            | Object::ValidatedCodec(..)
            | Object::RegistryKey(_)
            | Object::Holder(_)
            | Object::ResourceKey(_)
            | Object::Tag(..)
            | Object::UnitCodec(_)
            | Object::FullShape
            | Object::LevelRandom
            | Object::ModFuture(_)
            | Object::Shape(_)
            | Object::HeightmapType(_)
            | Object::ChunkPos(..)
            | Object::RecordCodec(_)
            | Object::CompoundCodec
            | Object::OpaquePredicate(_)
            | Object::Aabb(_)
            | Object::BiomeModification(_)
            | Object::Phase(_)
            | Object::BiomeSelector(_)
            | Object::Step(_)
            | Object::InlinePlaced(_)
            | Object::FeaturePart(_)
            | Object::ItemProperties(_)
            | Object::Food(_)
            | Object::ModItem(_)
            | Object::ModBlockItem(..)
            | Object::LevelResource(_)
            | Object::BlockProperties(_)
            | Object::ModBlock(_)
            | Object::MapColor(_)
            | Object::SoundType(_)
            | Object::ColorCollection(_)
            | Object::DyeColor(_)
            | Object::ModBlockEntityType(_)
            | Object::ModEntityTypeBuilder(_)
            | Object::ModEntityType(_)
            | Object::AttributeBuilder(_)
            | Object::Attribute(_)
            | Object::Effect(_)
            | Object::Dispenser(..)
            | Object::Stat(..)
            | Object::Advancement(_)
            | Object::Advancements
            | Object::AdvancementProgress(_)
            | Object::StatType(_)
            | Object::HostedClass(_)
            | Object::ModProfession(_)
            | Object::Hosted(_)
            | Object::ModMenuType(_)
            | Object::ModCodec(_)
            | Object::Equipment(_)
            | Object::EnvType(_)
            | Object::VanillaComponent(_)
            | Object::EntityType(_)
            | Object::Formatting(_)
            | Object::Stack(_)
            | Object::Compound(_)
            | Object::ListTag(_)
            | Object::LongArray(_)
            | Object::Nbt(_)
            | Object::Charset(_)
            | Object::Sound(_)
            | Object::AxisDirection(_)
            | Object::DeferredRegister(_)
            | Object::Vec3(..)
            | Object::DeferredHolder(..)
            | Object::ModProperty(..)
            | Object::ModState(..)
            | Object::EntityDimensions(..)
            | Object::DataAccessor(..)
            | Object::PoiType(..)
            | Object::EffectInstance(..)
            | Object::BlockParticle(..)
            | Object::Logger
            | Object::Loader
            | Object::RegistryAccess
            | Object::Inert
            | Object::Left(..)
            | Object::Light(..)
            | Object::FluidState(_)
            | Object::LevelDimension(_)
            | Object::ItemHolder(_)
            | Object::BlockHolder(_)
            | Object::BukkitPlugin(_)
            | Object::BukkitServer
            | Object::BukkitManager
            | Object::BukkitCommand(..)
            | Object::BukkitConfig(..)
            | Object::BukkitLogger(_)
            | Object::BukkitLocation(..)
            | Object::BukkitConsole
            | Object::BukkitScheduler
            | Object::BukkitTask(_)
            | Object::BukkitOptions(_)
            | Object::BukkitEnvironment(_)
            | Object::BukkitDescription(_)
            | Object::BukkitPermission(_)
            | Object::BukkitPermissionDefault(_)
            | Object::Polyglot(_)
            | Object::StreamCodec(_)
            | Object::PayloadRegistry(_)
            | Object::PayloadType(_)
            | Object::PackType(_)
            | Object::ResourceManagerHelper(_)
            | Object::ResourceManager
            | Object::PreparationBarrier
            | Object::ProfilerFiller
            | Object::Activity(_)
            | Object::InertCodec
            | Object::ServerConstant(..)
            | Object::SoundEvent(_)
            | Object::ItemPredicate(_)
            | Object::ItemSet(_)
            | Object::Ingredient(_)
            | Object::SetHolder(_)
            | Object::ItemPredicateBuilder(_)
            | Object::AdventureColour(_)
            | Object::AdventureDecoration(_)
            | Object::AdventureSerializer(_)
    )
}

/// Runs `calls` in the module's permanent arena and gives back what they made and nothing keeps
/// (`GeneralModule::in_reclaimable_arena`), with the server's constants they added. For the
/// server's events and hooks, whose results it reads as primitives or its objects.
fn reclaimable<R>(module: &GeneralModule, calls: impl FnOnce() -> R) -> Result<R> {
    static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    /// Ends the outer run: what it did not give back stays.
    struct End(bool);
    impl Drop for End {
        fn drop(&mut self) {
            if self.0 {
                RUN.set(0);
                ADDED.with(|added| added.borrow_mut().clear());
            }
        }
    }
    let _ = pumpkin_hybrid_compat::aot::general_runtime::HOLDS.set(held_words);
    let _ = pumpkin_hybrid_compat::aot::general_runtime::DROPPABLE
        .set(pumpkin_hybrid_compat::aot::general_runtime::Droppable { hide: hide_futures, restore: restore_futures, vacate: vacate_futures, still: living::still });
    let _end = End(RUN.get() == 0);
    if RUN.get() == 0 {
        RUN.set(RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    }
    module.in_reclaimable_arena(calls, |kept| {
        let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
        constants.give_back(|index| kept.contains(&(CONSTANT + index as u64)));
    })
}

/// The module's words a server object that lasts holds, for the module's collector.
fn held_words(handle: u64) -> Vec<i64> {
    let constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(Constant(object, _)) = handle.checked_sub(CONSTANT).and_then(|index| constants.all.get(index as usize)) else {
        return Vec::new();
    };
    match object {
        &Object::Pair(first, second) => vec![first, second],
        &Object::ItemHolder(word)
        | &Object::PoiType(word, ..)
        | &Object::InlinePlaced(word)
        | &Object::RecordCodec(word)
        | &Object::UnitCodec(word)
        | &Object::ValidatedCodec(_, word)
        | &Object::RecordField(_, word) => vec![word],
        Object::RecordFields(fields) => fields.iter().map(|&(_, word)| word).collect(),
        Object::RecordShape(fields, word) => fields.iter().map(|&(_, word)| word).chain([*word]).collect(),
        &Object::Codec(components::Codec::Own(word)) | &Object::StreamCodec(components::Stream::Own(word)) => vec![word],
        Object::ComponentPatch(patch) => patch.borrow().iter().map(|&(_, word)| word).collect(),
        Object::Returnable(value) => vec![value.borrow().1],
        Object::ModFuture(future) => future.borrow().words(),
        _ => Vec::new(),
    }
}

/// The futures that last and only the module may still use, each with the words it holds, which
/// a full collection does not find in it meanwhile (`restore_futures`).
fn hide_futures() -> Vec<(u64, Vec<i64>)> {
    let constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    hidden.clear();
    let mut held = Vec::new();
    for (at, known) in constants.all.iter().enumerate() {
        if let Constant(Object::ModFuture(future), 0) = known
            && Rc::strong_count(future) == 1
            && let Some(words) = future.try_borrow_mut().ok().and_then(|mut future| future.hide())
        {
            hidden.push(at);
            held.push((CONSTANT + at as u64, words));
        }
    }
    held
}

/// Gives the hidden futures their words again, but those of `gone`, whose places are free.
fn restore_futures(gone: &[u64]) {
    let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    let gone: std::collections::HashSet<u64> = gone.iter().copied().collect();
    for at in HIDDEN.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
        let handle = CONSTANT + at as u64;
        if gone.contains(&handle) {
            constants.vacate(at);
            pumpkin_hybrid_compat::aot::general_runtime::keep_hash(handle, None);
        } else if let Object::ModFuture(future) = &constants.all[at].0 {
            future.borrow_mut().show();
        }
    }
}

/// Frees the places of these futures, which only the table has, once the module dropped them.
fn vacate_futures(gone: &[u64]) {
    let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    for &handle in gone {
        let at = (handle - CONSTANT) as usize;
        if matches!(constants.all.get(at), Some(Constant(Object::ModFuture(future), 0)) if Rc::strong_count(future) == 1) {
            // The memory it leaves must not name what it held.
            if let Some(Constant(Object::ModFuture(future), _)) = constants.all.get(at) {
                future.borrow_mut().show();
            }
            constants.vacate(at);
            pumpkin_hybrid_compat::aot::general_runtime::keep_hash(handle, None);
        }
    }
}

/// The places of the futures hidden during a collection, under the module's lock.
static HIDDEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// The module's string of `text`, for the stages that make one.
pub(super) fn string_of(text: &str) -> i64 {
    string(text)
}

thread_local! {
    /// With `PUMPKIN_AOT_TRACE`, the last slots this thread served: what a failed call did.
    static LAST_CALLS: RefCell<std::collections::VecDeque<String>> = const { RefCell::new(std::collections::VecDeque::new()) };
}

/// Names what the module asked just before a call failed.
fn trace_last_calls() {
    LAST_CALLS.with(|last| {
        for call in last.borrow_mut().drain(..) {
            eprintln!("ANTES {call}");
        }
    });
}

fn trace_on() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("PUMPKIN_AOT_TRACE").is_some())
}

/// The process's handle of a constant, the same object each time, as Java's.
/// The handle that stands for `object` by itself: its kind and its number.
fn coded(object: &Object) -> Option<u64> {
    let (kind, id) = match object {
        Object::State(id) => (0, u32::from(*id)),
        Object::Block(block) => (1, u32::from(block.id.as_u16())),
        Object::Fluid(fluid) => (2, u32::from(fluid.id)),
        Object::FluidState(fluid) => (3, u32::from(fluid.id)),
        Object::BiomeHolder(id) => (4, u32::from(*id)),
        _ => return None,
    };
    // A state past them, with the wide ids, is a constant as any other.
    (id < 1 << 16).then(|| pumpkin_hybrid_compat::aot::general_runtime::CODED + (kind << 16 | u64::from(id)))
}

fn decoded(code: u64) -> Option<Object> {
    use pumpkin_data::fluid::Fluid;
    let id = code as u16;
    Some(match code >> 16 {
        0 => Object::State(id.into()),
        1 => Object::Block(Block::from_id(pumpkin_data::BlockId::from_raw(id)?)),
        2 => Object::Fluid(Fluid::from_id(id)?),
        3 => Object::FluidState(Fluid::from_id(id)?),
        4 => Object::BiomeHolder(id as u8),
        _ => return None,
    })
}

fn constant(object: Object, same: impl Fn(&Object) -> bool) -> i64 {
    if let Some(handle) = coded(&object) {
        return wrap(handle);
    }
    if matches!(object, Object::Direction(_) | Object::Axis(_) | Object::Plane(_) | Object::AxisDirection(_))
        && let Some(word) = values::of_server(&object)
    {
        return word;
    }
    let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    // The common constants are found by a hash of what they are, checked with `same`, so a
    // stale entry (a reclaimed run's constant, see `reclaimable`) is only a miss.
    if let Some(key) = constant_key(&object) {
        let mut index = CONSTANT_INDEX.lock().unwrap_or_else(PoisonError::into_inner);
        let index = index.get_or_insert_default();
        if let Some(&at) = index.get(&key)
            && constants.found(at, &same)
        {
            return wrap(CONSTANT + at as u64);
        }
        let at = constants.push(object);
        index.insert(key, at);
        return wrap(CONSTANT + at as u64);
    }
    // The rare ones among those found before of their kind, then by a scan of them all.
    static FOUND: Mutex<Option<HashMap<std::mem::Discriminant<Object>, Vec<usize>>>> = Mutex::new(None);
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    let found = found.get_or_insert_default().entry(std::mem::discriminant(&object)).or_default();
    if let Some(&at) = found.iter().find(|&&at| constants.found(at, &same)) {
        return wrap(CONSTANT + at as u64);
    }
    // What a reclaimed run took away with its constants.
    let kind = std::mem::discriminant(&object);
    found.retain(|&at| constants.all.get(at).is_some_and(|known| std::mem::discriminant(&known.0) == kind));
    let index = constants.all.iter().position(|known| known.1 != VACANT && same(&known.0)).filter(|&at| constants.found(at, &same));
    let index = index.unwrap_or_else(|| constants.push(object));
    found.push(index);
    wrap(CONSTANT + index as u64)
}

/// Where `constant` put each of the common constants: by `constant_key`. Locked after
/// `CONSTANTS`, never alone before it.
static CONSTANT_INDEX: Mutex<Option<HashMap<u64, usize, std::hash::BuildHasherDefault<Hashed>>>> = Mutex::new(None);

/// The hash of a key that is one already.
#[derive(Default)]
struct Hashed(u64);

impl std::hash::Hasher for Hashed {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only `u64` keys")
    }

    fn write_u64(&mut self, key: u64) {
        self.0 = key;
    }
}

/// A hash of what a common constant is, for `constant`'s index; `None` for the rare ones,
/// which a scan finds.
fn constant_key(object: &Object) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(object).hash(&mut hasher);
    match object {
        Object::State(id) => id.hash(&mut hasher),
        Object::Pos(x, y, z) => (x, y, z).hash(&mut hasher),
        Object::ChunkPos(x, z) => (x, z).hash(&mut hasher),
        Object::Block(block) => block.id.hash(&mut hasher),
        Object::ModBlock(index) => index.hash(&mut hasher),
        Object::Item(item) => item.id.hash(&mut hasher),
        Object::Fluid(fluid) => fluid.id.hash(&mut hasher),
        Object::Sound(sound) => (*sound as u16).hash(&mut hasher),
        Object::Direction(side) => (*side as u8).hash(&mut hasher),
        Object::Axis(axis) | Object::Plane(axis) => axis.hash(&mut hasher),
        Object::AxisDirection(positive) => positive.hash(&mut hasher),
        Object::Key(id) => id.hash(&mut hasher),
        Object::Identifier(id) | Object::ResourceKey(id) => id.hash(&mut hasher),
        Object::World(world) => (Arc::as_ptr(world) as usize).hash(&mut hasher),
        Object::Server(server) => (Arc::as_ptr(server) as usize).hash(&mut hasher),
        Object::Player(player) => (Arc::as_ptr(player) as usize).hash(&mut hasher),
        Object::LevelDimension(world) => (Arc::as_ptr(world) as usize).hash(&mut hasher),
        Object::Light(world, sky) => (Arc::as_ptr(world) as usize, sky).hash(&mut hasher),
        Object::FluidState(fluid) => fluid.id.hash(&mut hasher),
        Object::BlockHolder(block) => block.id.hash(&mut hasher),
        Object::ItemHolder(item) => item.hash(&mut hasher),
        Object::BiomeHolder(id) => id.hash(&mut hasher),
        Object::Structure(key) => key.hash(&mut hasher),
        Object::LevelRandom | Object::RegistryAccess | Object::Nbt(pumpkin_nbt::tag::NbtTag::End) => {}
        // Only the empty one is a constant.
        Object::Stack(_) => {}
        Object::Entity(entity) => entity.get_entity().entity_uuid.hash(&mut hasher),
        Object::RegistryKey(name)
        | Object::BuiltInRegistry(name)
        | Object::Holder(name)
        | Object::StateProperty(name)
        | Object::HeightmapType(name)
        | Object::OpaquePredicate(name) => name.hash(&mut hasher),
        Object::Tag(registry, id) => (registry, id).hash(&mut hasher),
        Object::Advancement(advancement) => std::ptr::from_ref(*advancement).hash(&mut hasher),
        Object::ServerConstant(class, field) => (class, field).hash(&mut hasher),
        Object::HostedClass(class) => class.hash(&mut hasher),
        _ => return None,
    }
    Some(hasher.finish())
}

/// `StateHolder.getValue`: the value a state has for a property, as the module's object.
fn state_value(id: BlockStateId, property: Object) -> Option<i64> {
    let redstone_power = || {
        (Block::from_state_id(id) == &Block::REDSTONE_WIRE).then_some(())?;
        Some(integer(i32::from(RedstoneWireLikeProperties::from_state_id(id).power)))
    };
    let facing_value = |value: &str| {
        direction(match value {
            "down" => BlockDirection::Down,
            "up" => BlockDirection::Up,
            "north" => BlockDirection::North,
            "south" => BlockDirection::South,
            "west" => BlockDirection::West,
            _ => BlockDirection::East,
        })
    };
    Some(match property {
        Object::Power => redstone_power()?,
        Object::ModProperty(key, ..) if key == "power" && Block::from_state_id(id) == &Block::REDSTONE_WIRE => {
            redstone_power()?
        }
        Object::StateProperty(key) => {
            // Vanilla throws for a property the state lacks: left unserved.
            let value = state_property(id, key)?;
            match key {
                "facing" => facing_value(value),
                _ => pumpkin_hybrid_compat::aot::general_runtime::boolean(value == "true")?,
            }
        }
        Object::ModProperty(key, values, class) => {
            // Vanilla throws for a property the state lacks: left unserved.
            let value = state_property(id, &key)?;
            if key == "facing" || values.iter().all(|v| matches!(v.as_str(), "down" | "up" | "north" | "south" | "west" | "east")) {
                facing_value(value)
            } else if values == ["true", "false"] {
                pumpkin_hybrid_compat::aot::general_runtime::boolean(value == "true")?
            } else if values.iter().all(|v| v.parse::<i32>().is_ok()) {
                integer(value.parse::<i32>().ok()?)
            } else if key == "axis" {
                add(Object::Axis(match value {
                    "x" => 0,
                    "y" => 1,
                    _ => 2,
                }))
            } else {
                deferred::enum_constant(&class?, value)?
            }
        }
        _ => return None,
    })
}

fn state(id: pumpkin_data::RawBlockStateId) -> i64 {
    constant(
        Object::State(id),
        |known| matches!(known, Object::State(other) if *other == id),
    )
}

pub(super) fn block(block: &'static Block) -> i64 {
    // A 1.21.1 mod's own, whose class it tests and casts to.
    if block.is_dynamic()
        && blocks::compiled()
        && let Some(index) = deferred::index_of(block)
    {
        return add(Object::ModBlock(index));
    }
    constant(
        Object::Block(block),
        |known| matches!(known, Object::Block(other) if other.id == block.id),
    )
}

fn direction(direction: BlockDirection) -> i64 {
    constant(
        Object::Direction(direction),
        |known| matches!(known, Object::Direction(other) if *other == direction),
    )
}

/// A block state's fluid as its `FluidState` has it: the source for a source or a waterlogged
/// block (and the water plants), the flowing fluid for a level, empty for none.
fn fluid_of(state: BlockStateId) -> &'static pumpkin_data::fluid::Fluid {
    use pumpkin_data::fluid::Fluid;
    Fluid::from_state_id(state).unwrap_or(
        if state.is_waterlogged()
            || matches!(
                state.to_block_id(),
                pumpkin_data::BlockId::KELP
                    | pumpkin_data::BlockId::KELP_PLANT
                    | pumpkin_data::BlockId::SEAGRASS
                    | pumpkin_data::BlockId::TALL_SEAGRASS
                    | pumpkin_data::BlockId::BUBBLE_COLUMN
            )
        {
            &Fluid::WATER
        } else {
            &Fluid::EMPTY
        },
    )
}

/// The random of the generation region at `address`, made on its first use on this thread and
/// kept until another region asks: `RandomState.getOrCreateRandomFactory(worldgen_region_random)`
/// at the center chunk's corner, as vanilla's `WorldGenRegion` has it.
fn region_random(address: usize, center: (i32, i32), seed: u64) -> *mut RandomGenerator {
    use pumpkin_util::random::xoroshiro128::Xoroshiro;
    thread_local! {
        static REGION: RefCell<Option<(usize, (i32, i32), Box<RandomGenerator>)>> = const { RefCell::new(None) };
    }
    REGION.with(|region| {
        let mut region = region.borrow_mut();
        if !matches!(&*region, Some((known, at, _)) if *known == address && *at == center) {
            let factory = Xoroshiro::from_seed(seed)
                .next_splitter()
                .split_string("minecraft:worldgen_region_random")
                .next_splitter();
            let random = factory.split_pos(center.0 << 4, 0, center.1 << 4);
            *region = Some((address, center, Box::new(RandomGenerator::Xoroshiro(random))));
        }
        let (_, _, random) = region.as_mut().expect("just set");
        &raw mut **random
    })
}

/// The value of a state's property `key`, `None` when its block has none.
fn state_property(state: BlockStateId, key: &str) -> Option<&'static str> {
    // The engine's `Property` has vanilla's values only: a mod's are read by name.
    if let Some(info) = Block::from_state_id(state).dynamic_info() {
        return info.value(info.state_index(state)?, key);
    }
    Block::from_state_id(state)
        .properties(state)?
        .to_props()
        .into_iter()
        .find(|prop| prop.key_str() == key)
        .map(|prop| prop.value_str())
}

/// `state` with its property `key` set to `value`, `None` when the block has no such property
/// or value.
pub(super) fn with_property(state: BlockStateId, key: &str, value: &str) -> Option<BlockStateId> {
    let block = Block::from_state_id(state);
    if let Some(info) = block.dynamic_info() {
        let index = info.with_value(info.state_index(state)?, key, value)?;
        return Some(block.states.get(usize::from(index))?.id);
    }
    let mut props = block.properties(state)?.to_props();
    let at = props.iter().position(|prop| prop.key_str() == key)?;
    props[at] = pumpkin_data::block_properties::Property::from_str_pair(key, value)?;
    Some(block.from_properties(&props).to_state_id(block))
}

/// A float argument, which crosses as its bits.
fn float(word: i64) -> f32 {
    f32::from_bits(word as u32)
}

fn plane(ordinal: u8) -> i64 {
    constant(Object::Plane(ordinal), |known| matches!(known, Object::Plane(other) if *other == ordinal))
}

fn axis_direction(positive: bool) -> i64 {
    constant(
        Object::AxisDirection(positive),
        |known| matches!(known, Object::AxisDirection(other) if *other == positive),
    )
}

fn key(id: &str) -> i64 {
    constant(
        Object::Key(id.to_owned()),
        |known| matches!(known, Object::Key(other) if other == id),
    )
}

fn get(handle: Option<u64>) -> Option<Object> {
    let handle = handle?;
    if let Some(code) = handle.checked_sub(pumpkin_hybrid_compat::aot::general_runtime::CODED) {
        return decoded(code);
    }
    if handle >= CONSTANT {
        let constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
        let known = constants.all.get(usize::try_from(handle - CONSTANT).ok()?)?;
        if known.1 == VACANT && trace_on() {
            eprintln!("STALE constant {handle:#x}");
            trace_last_calls();
        }
        return Some(known.0.clone());
    }
    let index = usize::try_from(handle).ok()?.checked_sub(1)?;
    SCOPE.with(|scope| scope.borrow().get(index).cloned())
}

fn argument(word: i64) -> Option<Object> {
    match handle_of(word) {
        Some(handle) => get(Some(handle)),
        None => values::of_module(word),
    }
}

fn position(object: Option<Object>) -> Option<BlockPos> {
    match object? {
        Object::Pos(x, y, z) => Some(BlockPos(Vector3::new(x, y, z))),
        _ => None,
    }
}

fn state_id(object: Option<Object>) -> Option<BlockStateId> {
    match object? {
        Object::State(id) => BlockStateId::from_raw(id),
        // One a mod took before its block was registered, as those of a point of interest.
        Object::ModState(index, values) => {
            let state = deferred::registered_block(index)?.default_state.id;
            values.iter().try_fold(state, |state, (key, value)| with_property(state, key, value))
        }
        _ => None,
    }
}

fn world(object: Option<Object>) -> Option<Arc<World>> {
    match object? {
        Object::World(world) => Some(world),
        _ => None,
    }
}

/// Vanilla's `Block` update flags as Pumpkin's.
fn flags(vanilla: i64) -> BlockFlags {
    [
        (1, BlockFlags::NOTIFY_NEIGHBORS),
        (2, BlockFlags::NOTIFY_LISTENERS),
        (16, BlockFlags::UPDATE_KNOWN_SHAPE),
        (32, BlockFlags::SKIP_DROPS),
        (64, BlockFlags::MOVED),
        (128, BlockFlags::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT),
        (256, BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK),
        (512, BlockFlags::SKIP_BLOCK_ADDED_CALLBACK),
    ]
    .into_iter()
    .filter(|(bit, _)| vanilla & bit != 0)
    .fold(BlockFlags::empty(), |all, (_, flag)| all | flag)
}

/// The world's `MinecraftServer.overworld()`.
fn overworld(world: &World) -> Option<Arc<World>> {
    world
        .server
        .upgrade()?
        .worlds
        .load()
        .iter()
        .find(|world| world.dimension.minecraft_name == "minecraft:overworld")
        .cloned()
}

/// The handler of the level's `<init>`, run when a handler first reads the level's field.
struct LevelInit {
    module: Arc<GeneralModule>,
    injection: ServerInjection,
}

static LEVEL_INIT: OnceLock<LevelInit> = OnceLock::new();

/// The `wireHandler` field of a level: vanilla sets it at the end of the level's constructor.
/// The server has no constructor to run it from, so the field is made the first time a call
/// reads it, in the arena of that outer call; what the mod keeps between updates is its
/// configuration, which the constructor reads again.
// shortcut: the handler and its node cache are made anew in each outer call; keep them for
// the level's life once the module's objects can outlive a call.
fn level_field(world: &Arc<World>) -> Option<i64> {
    let slot = Arc::as_ptr(world) as usize;
    if let Some(word) = FIELDS.with(|fields| fields.borrow().get(&slot).copied()) {
        return Some(word);
    }
    let init = LEVEL_INIT.get()?;
    let root = overworld(world)?.level.level_folder.root_folder.clone();
    let callback = Rc::new(Cell::new(false));
    let words = [
        add(Object::World(world.clone())),
        add(Object::Server(world.server.upgrade()?)),
        0,
        add(Object::Storage(root)),
        0,
        key(world.dimension.minecraft_name),
        0,
        0,
        0,
        0,
        0,
        add(Object::Callback(callback)),
    ];
    run(&init.module, &init.injection, &words);
    FIELDS.with(|fields| fields.borrow().get(&slot).copied())
}

/// Runs a handler; the scope and the fields end with the outer call.
fn run(module: &GeneralModule, injection: &ServerInjection, words: &[i64]) -> Option<i64> {
    invoke(
        module,
        &(
            injection.mixin.clone(),
            injection.handler.clone(),
            injection.handler_descriptor.clone(),
        ),
        words,
    )
}

/// Calls a compiled method in the current scope: its result word, or `None` when it threw or
/// reached what the server does not model, which the log names.
fn invoke(module: &GeneralModule, method: &Target, words: &[i64]) -> Option<i64> {
    let outcome = together(|| module.call(&method.0, &method.1, &method.2, words));
    report(outcome, method)
}

/// Runs calls of the module in one scope and one arena: the objects and fields the first
/// leaves stay for the rest, and go when the outer run ends.
fn together<R>(calls: impl FnOnce() -> R) -> R {
    /// Leaves the call, also when it unwinds.
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            let outer = DEPTH.with(|depth| {
                depth.set(depth.get() - 1);
                depth.get() == 0
            });
            if outer {
                menus::settle(true);
                SCOPE.with(|scope| scope.borrow_mut().clear());
                FIELDS.with(|fields| fields.borrow_mut().clear());
            }
        }
    }
    DEPTH.with(|depth| depth.set(depth.get() + 1));
    let _leave = Leave;
    pumpkin_hybrid_compat::aot::general_runtime::in_one_arena(calls)
}

/// A call's result word, or `None` with the reason in the log.
fn report(outcome: Result<(i32, i64)>, method: &Target) -> Option<i64> {
    match outcome {
        Ok((0, value)) => Some(value),
        Ok((status, _)) => {
            warn(&format!(
                "{}.{} terminó con el estado {status}",
                method.0, method.1
            ));
            None
        }
        Err(error) => {
            warn(&format!("{}.{}: {error}", method.0, method.1));
            None
        }
    }
}

/// A warning for the log, and with `PUMPKIN_AOT_TRACE` also for standard error, as the mod's
/// initializers run before the log is up.
fn warn(text: &str) {
    tracing::warn!("{text}");
    if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
        eprintln!("{text}");
    }
}

/// A compiled method: class, name and descriptor.
type Target = (String, String, String);

/// A lambda the mod handed the server: its target and the values it captured, first.
#[derive(Clone)]
struct Call {
    target: Target,
    captured: Vec<i64>,
}

impl Call {
    fn of(module: &GeneralModule, word: i64) -> Option<Self> {
        let (target, captured) = module.lambda_call(word)?;
        Some(Self { target, captured })
    }

    /// The target's words: the captured values, then `rest`.
    fn words(&self, rest: &[i64]) -> Vec<i64> {
        let mut words = self.captured.clone();
        words.extend_from_slice(rest);
        words
    }
}

/// A command requirement predicate: a direct module lambda or a decomposed `Lists` combinator.
#[derive(Clone)]
enum RequirementCall {
    Direct(Call),
    And(Box<RequirementCall>, Box<RequirementCall>),
    Or(Box<RequirementCall>, Box<RequirementCall>),
    Not(Box<RequirementCall>),
    Const(bool),
}

impl RequirementCall {
    fn of(module: &GeneralModule, word: i64) -> Option<Self> {
        if let Some(call) = Call::of(module, word) {
            return Some(Self::Direct(call));
        }
        let ((class, name, _), captured) = module.raw_lambda(word)?;
        if class != "pumpkin/library/Lists" {
            return None;
        }
        if name.starts_with("lambda$andPredicate$") && captured.len() == 2 {
            Some(Self::And(
                Box::new(Self::of(module, captured[0])?),
                Box::new(Self::of(module, captured[1])?),
            ))
        } else if name.starts_with("lambda$orPredicate$") && captured.len() == 2 {
            Some(Self::Or(
                Box::new(Self::of(module, captured[0])?),
                Box::new(Self::of(module, captured[1])?),
            ))
        } else if name.starts_with("lambda$orPredicate$") && captured.is_empty() {
            Some(Self::Const(true))
        } else if name.starts_with("lambda$negatePredicate$") && captured.len() == 1 {
            Some(Self::Not(Box::new(Self::of(module, captured[0])?)))
        } else if name.starts_with("lambda$negatePredicate$") && captured.is_empty() {
            Some(Self::Const(false))
        } else {
            None
        }
    }

    fn eval(&self, module: &GeneralModule, arg: i64) -> bool {
        match self {
            Self::Direct(call) => {
                let words = call.words(&[arg]);
                invoke(module, &call.target, &words).is_some_and(|value| value != 0)
            }
            Self::And(a, b) => a.eval(module, arg) && b.eval(module, arg),
            Self::Or(a, b) => a.eval(module, arg) || b.eval(module, arg),
            Self::Not(inner) => !inner.eval(module, arg),
            Self::Const(value) => *value,
        }
    }
}

/// The hooks of a JAR's mixins into `RedstoneWireBlock`.
struct Wire {
    module: Arc<GeneralModule>,
    update_power: Option<ServerInjection>,
    on_place: Option<ServerInjection>,
    on_remove: Option<ServerInjection>,
    neighbor_changed: Option<ServerInjection>,
}

impl Wire {
    /// Calls a handler with `this` the wire block and its callback last: whether it cancelled.
    fn handle(&self, injection: Option<&ServerInjection>, words: Vec<i64>) -> bool {
        let Some(injection) = injection else {
            return false;
        };
        let callback = Rc::new(Cell::new(false));
        let mut all = vec![block(&Block::REDSTONE_WIRE)];
        all.extend(words);
        all.push(add(Object::Callback(callback.clone())));
        run(&self.module, injection, &all);
        injection.cancellable && callback.get()
    }
}

impl WireHooks for Wire {
    fn on_place(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        state_id: BlockStateId,
        old: BlockStateId,
    ) {
        let words = vec![
            state(state_id.as_raw()),
            add(Object::World(world.clone())),
            add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)),
            state(old.as_raw()),
            0,
        ];
        self.handle(self.on_place.as_ref(), words);
    }

    fn on_remove(&self, world: &Arc<World>, pos: &BlockPos, state_id: BlockStateId, moved: bool) {
        let words = vec![
            state(state_id.as_raw()),
            add(Object::World(world.clone())),
            add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)),
            i64::from(moved),
        ];
        self.handle(self.on_remove.as_ref(), words);
    }

    /// Vanilla's orientation is `null` without experimental redstone, which Pumpkin lacks.
    fn neighbor_changed(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        state_id: BlockStateId,
        source: &Block,
    ) -> bool {
        let words = vec![
            state(state_id.as_raw()),
            add(Object::World(world.clone())),
            add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)),
            block(Block::from_id(source.id)),
            0,
            0,
        ];
        self.handle(self.neighbor_changed.as_ref(), words)
    }

    fn update_power_strength(
        &self,
        world: &Arc<World>,
        pos: &BlockPos,
        state_id: BlockStateId,
    ) -> bool {
        let words = vec![
            add(Object::World(world.clone())),
            add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)),
            state(state_id.as_raw()),
            0,
            0,
        ];
        self.handle(self.update_power.as_ref(), words)
    }
}

/// Loads the general module of a JAR whose mixins target Minecraft's classes and installs the
/// engine's hooks for them.
/// Collective's initializer, which Fabric runs before the mods that depend on it.
/// The block entity types the NeoForge mods' `DeferredRegister`s made, for Pumpkin's registry.
pub(super) fn mod_block_entities() -> Vec<pumpkin_core::block::entities::DynamicBlockEntityRegistration> {
    block_entities::take_block_entities()
}

/// The behaviours of the code mods' own block classes.
pub(super) fn block_behaviours() -> Vec<(pumpkin_data::BlockId, Arc<dyn pumpkin_core::block::BlockBehaviour>)> {
    blocks::behaviours()
}

/// See [`blocks::settle`].
pub(super) fn settle_blocks() -> std::collections::HashSet<pumpkin_data::RawBlockStateId> {
    blocks::settle()
}

pub(super) use items::mod_entry_keys;

/// How the engine makes the code mods' entities, once the module compiles Minecraft's own.
pub(super) fn mod_entity_factories()
    -> HashMap<&'static str, pumpkin_core::entity::r#type::DynamicEntityFactory>
{
    let compiled = MODULE.get().is_some_and(|module| module.compiles("net/minecraft/world/entity/Entity"));
    if compiled { living::factories(entities::registered()) } else { HashMap::new() }
}

pub(super) fn mod_entity_types()
    -> Vec<(pumpkin_data::entity::EntityType, &'static pumpkin_data::entity::EntityType)>
{
    entities::dynamic_entity_types()
}

pub(super) fn install_collective() -> Result<()> {
    collective::install_from_mods()
}

/// The code mods of the instance run as one module, as their statics are shared in Fabric: a
/// mod reads what the code mods it depends on keep.
/// `neoforge`: the JARs are NeoForge mods, already in load order, run from their `@Mod`
/// classes and event buses instead of Fabric's initializers.
pub(super) fn install(jars: &[PathBuf], fml: Option<pumpkin_hybrid_compat::aot::Fml>) -> Result<()> {
    let neoforge = fml.is_some();
    let jars = if neoforge {
        jars.to_vec()
    } else {
        pumpkin_hybrid_compat::aot::code_mod_order(jars)?
    };
    let Some(jar) = jars.last().map(PathBuf::as_path) else {
        return Ok(());
    };
    let mut injections = Vec::new();
    for member in &jars {
        injections.extend(server_injections(member, fml)?);
    }
    let missing = unhooked(&injections);
    if !missing.is_empty() {
        return Err(format!("{}: sin gancho para {}", jar.display(), missing.join(", ")).into());
    }
    let cache = Path::new(".aot-cache/general");
    let (directory, _) = match jars.as_slice() {
        [single] if !neoforge => pumpkin_hybrid_compat::aot::general_cached(single, cache, &[])?,
        _ => {
            let members: Vec<&Path> = jars.iter().map(PathBuf::as_path).collect();
            pumpkin_hybrid_compat::aot::general_cached_group(&members, cache, fml)?
        }
    };
    let module = Arc::new(GeneralModule::load(&directory, Box::new(serve))?);
    for member in &jars {
        collective::check(&module, member)?;
    }
    let find = |target: &str, method: &str| {
        injections
            .iter()
            .find(|injection| injection.target == target && injection.method == method)
            .cloned()
    };
    for injection in &injections {
        if !module.has(
            &injection.mixin,
            &injection.handler,
            &injection.handler_descriptor,
        ) {
            return Err(format!(
                "{}: {}.{} sin compilar",
                jar.display(),
                injection.mixin,
                injection.handler
            )
            .into());
        }
    }
    MODULE
        .set(module.clone())
        .map_err(|_| "ya hay un módulo de mixins del servidor")?;
    recipe_book::install();
    dispensers::install();
    hives::install();
    loot::install();
    if let Some(injection) = find("net/minecraft/server/MinecraftServer", "saveAllChunks") {
        SAVE.set(injection.clone()).ok();
        SAVE_HOOKS
            .set(Box::new(Save))
            .map_err(|_| "ya hay ganchos de guardado")?;
    }
    CODE.set((jar.to_owned(), directory.clone())).ok();
    texts::load_languages(&jars);
    JARS.set(jars.clone()).ok();
    if let Some(injection) = find(END_CITY, "generatePieces") {
        END_CITY_REDIRECT.set(injection).ok();
        END_CITY_LAYOUT
            .set(Box::new(end_city::layout))
            .map_err(|_| "ya hay una disposición de ciudades del End")?;
    }
    if let Some(injection) = find("net/minecraft/world/inventory/AnvilMenu", "createResult") {
        ANVIL_RESULT.set(injection).ok();
        pumpkin_inventory::anvil::ANVIL_RESULT_HOOK
            .set(Box::new(items::anvil_result))
            .map_err(|_| "ya hay un gancho del yunque")?;
    }
    if let Some(injection) = find(BIOME_MODIFICATION, "finalizeWorldGen") {
        BIOME_START.set(injection).ok();
    }
    if let Some(injection) = find(COMMANDS, "<init>") {
        COMMANDS_INIT.set(injection).ok();
    }
    if let Some(injection) = find(LEVEL, "<init>") {
        LEVEL_INIT
            .set(LevelInit {
                module: module.clone(),
                injection,
            })
            .map_err(|_| "ya hay un constructor de nivel instalado")?;
    }
    let wire = Wire {
        module: module.clone(),
        update_power: find(WIRE, "updatePowerStrength"),
        on_place: find(WIRE, "onPlace"),
        on_remove: find(WIRE, "affectNeighborsAfterRemoval"),
        neighbor_changed: find(WIRE, "neighborChanged"),
    };
    if wire.update_power.is_some()
        || wire.on_place.is_some()
        || wire.on_remove.is_some()
        || wire.neighbor_changed.is_some()
    {
        WIRE_HOOKS
            .set(Box::new(wire))
            .map_err(|_| "ya hay ganchos del cable de redstone")?;
    }
    // NeoForge's FML builds the `@Mod` objects and posts the mod lifecycle on their buses.
    if neoforge {
        neoforge::construct(&module, &jars, fml.unwrap_or(pumpkin_hybrid_compat::aot::Fml::NeoForge))?;
    }
    // Fabric Loader runs the `main` initializers before the server makes its levels; what they
    // keep in the mod's statics stays, so they run in the permanent arena.
    for member in jars.iter().filter(|_| !neoforge) {
        for class in pumpkin_hybrid_compat::aot::fabric_initializers(member)? {
            // An entrypoint the module makes runs through its runner; one that is the
            // server's object gets the loader's.
            let runner = pumpkin_hybrid_compat::aot::ENTRY_RUNNER;
            let (method, words) = if module.has(&class, runner, "()V") {
                ((class, runner.to_owned(), "()V".to_owned()), Vec::new())
            } else if module.has(&class, "onInitialize", "()V") {
                (
                    (class, "onInitialize".to_owned(), "()V".to_owned()),
                    vec![add(Object::Entrypoint)],
                )
            } else {
                return Err(
                    format!("{}: {class}.onInitialize sin compilar", member.display()).into(),
                );
            };
            module
                .in_permanent_arena(|| invoke(&module, &method, &words))?
                .ok_or_else(|| format!("{}: {}.onInitialize falló", member.display(), method.0))?;
        }
    }
    let (to_client, to_server, receivers) = networking::counts();
    if to_client + to_server + receivers > 0 {
        println!("Red de los mods: {to_client} paquetes al cliente, {to_server} al servidor, {receivers} receptores");
    }
    // `DimensionType.minY` and `height`, which vanilla reads whenever it needs a level's range:
    // the handlers' values once the initializers ran, which nothing changes until a restart.
    let min_y = find("net/minecraft/world/level/dimension/DimensionType", "minY");
    let height = find(
        "net/minecraft/world/level/dimension/DimensionType",
        "height",
    );
    let returned = |injection: &Option<ServerInjection>| {
        let injection = injection.as_ref()?;
        let state = Rc::new(RefCell::new((false, 0)));
        let words = [
            add(Object::Dimension),
            add(Object::Returnable(state.clone())),
        ];
        run(&module, injection, &words)?;
        let (cancelled, value) = *state.borrow();
        cancelled.then(|| read_integer(value)).flatten()
    };
    let ranges = DIMENSION_TYPES
        .iter()
        .map(|id| ((*id).to_owned(), returned(&min_y), returned(&height)))
        .filter(|(_, min_y, height)| min_y.is_some() || height.is_some())
        .collect();
    DIMENSION_RANGES.set(ranges).ok();
    generation_hooks(&module, &find)?;
    engine_hooks::install(&module, &injections, &find)?;
    println!(
        "Mixins del servidor: {} inyecciones de {}",
        injections.len(),
        jar.display()
    );
    Ok(())
}

/// The lines `Scanner.nextLine` returns: ended by `\r\n`, `\n`, `\r`, U+2028, U+2029 or
/// U+0085, without their ends, and a last line only when something follows the last end.
fn java_lines(text: &str) -> VecDeque<String> {
    let mut lines = VecDeque::new();
    let mut line = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' | '\u{2028}' | '\u{2029}' | '\u{85}' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push_back(std::mem::take(&mut line));
            }
            _ => line.push(c),
        }
    }
    if !line.is_empty() {
        lines.push_back(line);
    }
    lines
}

fn rotation_word(rotation: Rotation) -> i64 {
    constant(
        Object::Rotation(rotation),
        |known| matches!(known, Object::Rotation(other) if *other == rotation),
    )
}

/// The vertical ranges the installed mod gives the vanilla dimension types: type, bottom and
/// height, each when a handler changed it.
/// The behaviours of the items the code mods registered, for Pumpkin's item registry.
pub(super) fn item_behaviours() -> Vec<(u16, Arc<dyn pumpkin_core::item::ItemBehaviour>)> {
    items::behaviours()
}

pub(super) fn dimension_ranges() -> Vec<(String, Option<i32>, Option<i32>)> {
    DIMENSION_RANGES.get().cloned().unwrap_or_default()
}

fn axis(direction: BlockDirection) -> u8 {
    match direction {
        BlockDirection::West | BlockDirection::East => 0,
        BlockDirection::Down | BlockDirection::Up => 1,
        BlockDirection::North | BlockDirection::South => 2,
    }
}

/// A path a mod may use: relative, or absolute under the server's directory, never through
/// `..`; `None` for any other.
/// A glob of literal characters and `*` (any run of characters) over a whole name.
fn glob_matches(glob: &str, name: &str) -> bool {
    let parts: Vec<&str> = glob.split('*').collect();
    let (first, rest) = parts.split_first().expect("split gives one part");
    let Some(mut remaining) = name.strip_prefix(first) else {
        return false;
    };
    let Some((last, middle)) = rest.split_last() else {
        return remaining.is_empty();
    };
    for part in middle {
        match remaining.find(part) {
            Some(at) => remaining = &remaining[at + part.len()..],
            None => return false,
        }
    }
    remaining.len() >= last.len() && remaining.ends_with(last)
}

#[test]
fn globs_match_as_java() {
    assert!(glob_matches("*.cfg", "Copper.cfg"));
    assert!(!glob_matches("*.cfg", "Copper.cfg.bak"));
    assert!(glob_matches("a*b*c", "abbc"));
    assert!(!glob_matches("a*bc", "abc_"));
    assert!(glob_matches("x", "x"));
}

fn inside_server(path: PathBuf) -> Option<PathBuf> {
    let up = path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir));
    let inside = path.is_relative()
        || std::env::current_dir().is_ok_and(|server| path.starts_with(server));
    (!up && inside).then_some(path)
}

/// A value object's text, which its `equals` compares and its `hashCode` follows; `None` for
/// the objects Java compares by identity (blocks, states, levels), which the server's constants
/// keep one handle each.
fn value_text(object: &Object) -> Option<String> {
    match object {
        Object::Identifier(id) => Some(format!("identifier {id}")),
        Object::ResourceKey(id) | Object::Key(id) => Some(format!("key {id}")),
        Object::Tag(registry, id) => Some(format!("tag {registry} {id}")),
        Object::Path(path) => Some(format!("path {}", path.display())),
        Object::ChunkPos(x, z) => Some(format!("chunk {x} {z}")),
        Object::Pos(x, y, z) => Some(format!("pos {x} {y} {z}")),
        Object::Text(text) => Some(format!("text {:?}", text.borrow().0)),
        Object::TextStyle(style) => Some(format!("style {style:?}")),
        Object::TextContents(contents) => Some(format!("contents {contents}")),
        Object::HandStack(player, slot) => Some(format!("held {} {slot}", player.gameprofile.id)),
        Object::Player(player) => Some(format!("entity {}", player.gameprofile.id)),
        Object::Entity(entity) => Some(format!("entity {}", entity.get_entity().entity_uuid)),
        Object::Item(_) | Object::ModItem(_) | Object::ModBlockItem(..) => items::item_id(object).map(|id| format!("item {id}")),
        _ => None,
    }
}

/// Whether two objects are the same value: their `value_text`s, without writing the common ones.
fn same_value(one: &Object, other: Option<&Object>) -> bool {
    let Some(other) = other else { return false };
    match (one, other) {
        (Object::Identifier(a), Object::Identifier(b)) => a == b,
        (Object::ResourceKey(a) | Object::Key(a), Object::ResourceKey(b) | Object::Key(b)) => a == b,
        (Object::Player(_) | Object::Entity(_), Object::Player(_) | Object::Entity(_)) => uuid_of(one) == uuid_of(other),
        _ => value_text(one).is_some_and(|one| value_text(other) == Some(one)),
    }
}

/// `String.hashCode`.
fn java_hash(text: &str) -> i32 {
    text.encode_utf16()
        .fold(0_i32, |hash, unit| hash.wrapping_mul(31).wrapping_add(i32::from(unit)))
}

/// `equals` and `hashCode` of a server object. An `Identifier` hashes as vanilla's (its
/// namespace's and path's), a path as `UnixPath` (its bytes); other value objects by their
/// text, and the rest by identity, which for the server's constants is their handle.
fn identity(name: &str, receiver: u64, this: &Object, arguments: &[i64]) -> Option<i64> {
    if name == "equals" {
        let other_handle = pumpkin_hybrid_compat::aot::general_runtime::handle_of(arguments[0]);
        let same = other_handle == Some(receiver) || same_value(this, argument(arguments[0]).as_ref());
        return Some(i64::from(same));
    }
    let hash = match this {
        Object::Identifier(id) => {
            let (namespace, path) = id.split_once(':')?;
            java_hash(namespace).wrapping_mul(31).wrapping_add(java_hash(path))
        }
        // `ChunkPos.hash(x, z)` and `Vec3i.hashCode`, as vanilla's.
        Object::ChunkPos(x, z) => {
            let k = 1_664_525_i32.wrapping_mul(*x).wrapping_add(1_013_904_223);
            let l = 1_664_525_i32.wrapping_mul(*z ^ -559_038_737).wrapping_add(1_013_904_223);
            k ^ l
        }
        Object::Pos(x, y, z) => y.wrapping_add(z.wrapping_mul(31)).wrapping_mul(31).wrapping_add(*x),
        Object::Path(path) => path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0_i32, |hash, &byte| hash.wrapping_mul(31).wrapping_add(i32::from(byte))),
        other => match value_text(other) {
            Some(text) => java_hash(&text),
            // shortcut: identity as the handle, which differs for two handles of one server
            // object that is not a constant; such objects have no slot in a map today.
            None => (receiver ^ (receiver >> 32)) as i32,
        },
    };
    if !matches!(this, Object::Text(_) | Object::TextStyle(_) | Object::TextContents(_)) && lasts(receiver) {
        pumpkin_hybrid_compat::aot::general_runtime::keep_hash(receiver, Some(hash));
    }
    Some(i64::from(hash))
}

/// With `PUMPKIN_AOT_PROFILE_SLOTS`, each slot's calls and their time, with what they call in turn, by
/// the slot's address: the module's live for the process.
static SLOTS: Mutex<Option<HashMap<usize, (u64, std::time::Duration)>>> = Mutex::new(None);

/// The slot a handler calls, served on Pumpkin's objects; `None` for one Pumpkin does not
/// model, which the module reports as `UNSUPPORTED` and the log names once.
fn serve(slot: &HostSlot, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    static REPORTED: Mutex<Vec<HostSlot>> = Mutex::new(Vec::new());
    // A generation worker gives the module to the server's waiting threads here, at a call of
    // its own code: never in `equals`, `hashCode`, `toString` or `compareTo`, which the
    // module's collections call halfway through a change.
    let noted = known(slot);
    if noted.is_some_and(|known| known.between) {
        pumpkin_hybrid_compat::aot::general_runtime::yield_to_others();
        pumpkin_hybrid_compat::aot::general_runtime::collect_between_calls();
    }
    static MEASURED: OnceLock<bool> = OnceLock::new();
    let measured = *MEASURED.get_or_init(|| std::env::var_os("PUMPKIN_AOT_PROFILE_SLOTS").is_some());
    let started = (measured || trace_on()).then(std::time::Instant::now);
    // With `PUMPKIN_AOT_TRACE_ENTER`, each slot as it starts: a call that never returns is named.
    static TRACE_ENTER: OnceLock<bool> = OnceLock::new();
    if *TRACE_ENTER.get_or_init(|| std::env::var_os("PUMPKIN_AOT_TRACE_ENTER").is_some()) {
        eprintln!("ENTER {}.{}", slot.class, slot.name);
    }
    let answer = serve_noted(slot, noted, receiver, arguments).or_else(|| {
        let answer = inert_codec(slot, receiver).or_else(|| unmodelled_registration(slot, receiver, arguments))?;
        if let Some(known) = noted {
            known.keep(answer);
        }
        Some(answer)
    });
    if let Some(started) = started
        && trace_on()
        && started.elapsed().as_millis() > 1000
    {
        eprintln!("SLOWSLOT {}.{} {} ms", slot.class, slot.name, started.elapsed().as_millis());
    }
    if let Some(started) = started.filter(|_| measured) {
        let mut slots = SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (calls, time) = slots.get_or_insert_default().entry(std::ptr::from_ref(slot) as usize).or_insert_with(|| {
            (0, std::time::Duration::ZERO)
        });
        *calls += 1;
        *time += started.elapsed();
    }
    if trace_on() {
        LAST_CALLS.with(|last| {
            let mut last = last.borrow_mut();
            if last.len() == 48 {
                last.pop_front();
            }
            last.push_back(format!("{}.{} {arguments:x?} -> {answer:x?}", slot.class, slot.name));
        });
    }
    // `PUMPKIN_AOT_TRACE_CALLS=1` names every call; any other value, those with one of its parts.
    static TRACE_CALLS: OnceLock<Option<String>> = OnceLock::new();
    if let Some(wanted) = TRACE_CALLS.get_or_init(|| std::env::var("PUMPKIN_AOT_TRACE_CALLS").ok()) {
        let called = format!("{}.{}", slot.class, slot.name);
        if wanted == "1" || wanted.split('|').any(|part| called.contains(part)) {
            eprintln!("CALL {called} -> {answer:?}");
        }
    }
    if answer.is_none() {
        if trace_on() {
            trace_last_calls();
            for &word in arguments {
                eprintln!("ARGUMENT {word:x} {:?}", MODULE.get().and_then(|module| module.class_of(word)));
            }
        }
        let mut reported = REPORTED.lock().unwrap_or_else(PoisonError::into_inner);
        if !reported.contains(slot) {
            let on = match get(receiver) {
                Some(Object::LifecycleEvent(event)) => format!(" en {event:?}"),
                Some(Object::Inert) => " en un objeto inerte".to_owned(),
                Some(Object::CommandEvent) => " en CommandRegistrationCallback".to_owned(),
                Some(Object::Server(_)) => " en el servidor".to_owned(),
                Some(Object::World(_)) => " en un nivel".to_owned(),
                Some(Object::BuiltInRegistry(registry)) => format!(" en el registro {registry}"),
                Some(other) => format!(" en otro objeto del servidor ({:?})", std::mem::discriminant(&other)),
                None => String::new(),
            };
            warn(&format!(
                "Mixins del servidor: sin servir {}.{}{}{on}",
                slot.class, slot.name, slot.descriptor
            ));
            reported.push(slot.clone());
        }
    }
    answer
}

/// A codec a mod builds that no model serves: DataFixerUpper's and Minecraft's codecs, stream
/// codecs and their builders. A mod makes them in its static initializers and keeps them for
/// its data and its packets, so what builds one (a factory, a static field, a call on another
/// such codec) gives an inert codec, and encoding or decoding with it stays unserved, which
/// the log names at that use.
// shortcut: data and packets of a mod that go through an unmodelled codec fail where used;
// model the codec (`components`, `block_entities`, `saved_data`) when a mod reaches that use.
fn inert_codec(slot: &HostSlot, receiver: Option<u64>) -> Option<i64> {
    let returned = slot.descriptor.rsplit_once(')').map(|(_, returned)| returned)?;
    let codec_like = |name: &str| {
        name.starts_with("Lcom/mojang/serialization/")
            || name.starts_with("Lcom/mojang/datafixers/")
            || name.starts_with("Lnet/minecraft/network/codec/")
            || name.ends_with("Codec;")
    };
    let inert = matches!(get(receiver), Some(Object::InertCodec));
    if slot.name == "instanceof" {
        return inert.then_some(1);
    }
    let builds = codec_like(returned)
        && !returned.starts_with("Lcom/mojang/serialization/DataResult;")
        && !returned.starts_with("Lcom/mojang/serialization/Dynamic;");
    builds.then(|| add(Object::InertCodec))
}

/// A registration no model serves: `Registry.register` into a registry whose content the server
/// does not take from mods (recipe types, particles, stats…) gives back the value, as
/// Minecraft's does, and the log names the registry once; `registerForHolder` and a sound event
/// a mod makes are inert. The mod keeps working with its own objects.
// shortcut: such content does nothing in the server (a mod's particles, recipe types, sounds);
// model its registry when a mod's content of that kind must act.
fn unmodelled_registration(slot: &HostSlot, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    static NAMED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let class = slot.class.rsplit('/').next().unwrap_or_default();
    match (class, slot.name.as_str()) {
        ("Registry", "register") if arguments.len() == 3 => {
            let registry = match argument(arguments[0]) {
                Some(Object::BuiltInRegistry(registry) | Object::RegistryKey(registry)) => registry.to_owned(),
                _ => "?".to_owned(),
            };
            let key_id = match argument(arguments[1]) {
                Some(Object::Identifier(id)) => Some(id),
                _ => read_string(arguments[1]).map(|id| if id.contains(':') { id } else { format!("minecraft:{id}") }),
            };
            // An item or block that reaches here is one no model made: name what it is.
            if matches!(registry.as_str(), "minecraft:item" | "minecraft:block") {
                let kind = match argument(arguments[2]) {
                    Some(Object::ModItem(_)) => "ModItem",
                    Some(Object::ModBlockItem(..)) => "ModBlockItem",
                    Some(Object::ModBlock(_)) => "ModBlock",
                    Some(Object::Inert) => "Inert",
                    Some(_) => "objeto del servidor",
                    None => "objeto del módulo",
                };
                let key = key_id.as_deref().unwrap_or("clave no Identifier");
                warn(&format!("Registro {registry}: {key} es {kind}"));
            }
            // Kept for iterating and looking up the registry (`items::registry_entries` / `Registry.get`).
            pumpkin_hybrid_compat::aot::general_runtime::retain_word(arguments[2]);
            items::record_mod_entry(&registry, key_id, arguments[2]);
            let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
            if !named.contains(&registry) {
                warn(&format!("Registro {registry}: lo que el mod registra queda en el mod"));
                named.push(registry);
            }
            Some(arguments[2])
        }
        // A hosted class's literal (`NPCEntity.class`): the class, by name.
        (_, "class") if slot.descriptor == "()Ljava/lang/Class;" => {
            let class = slot.class.clone();
            Some(constant(Object::HostedClass(class.clone()), move |known| matches!(known, Object::HostedClass(other) if *other == class)))
        }
        // An attribute, whose holder the module's entities read and the server's know by key.
        ("Registry", "registerForHolder")
            if arguments.len() == 3 && matches!(argument(arguments[0]), Some(Object::BuiltInRegistry("minecraft:attribute"))) =>
        {
            let Some(Object::Identifier(key)) = argument(arguments[1]) else { return None };
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            items::record_mod_entry("minecraft:attribute", Some(key.clone()), arguments[2]);
            Some(entities::attribute(key))
        }
        ("Registry", "registerForHolder")
            if arguments.len() == 3 && matches!(argument(arguments[0]), Some(Object::BuiltInRegistry("minecraft:mob_effect"))) =>
        {
            let Some(Object::Identifier(key)) = argument(arguments[1]) else { return None };
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            items::record_mod_entry("minecraft:mob_effect", Some(key.clone()), arguments[2]);
            Some(effects::holder(key))
        }
        ("Registry", "registerForHolder") => Some(add(Object::Inert)),
        ("SoundEvent", "createVariableRangeEvent" | "createFixedRangeEvent") => {
            let Some(Object::Identifier(id)) = argument(arguments.first().copied().unwrap_or(0)) else {
                return None;
            };
            Some(add(Object::SoundEvent(id)))
        }
        ("SoundEvent", "getLocation") => match get(receiver)? {
            Object::SoundEvent(id) => Some(add(Object::Identifier(id))),
            Object::Sound(sound) => {
                let name = match sound {
                    pumpkin_data::sound::Sound::EntityExperienceOrbPickup => "minecraft:entity.experience_orb.pickup",
                    pumpkin_data::sound::Sound::EntityPlayerLevelup => "minecraft:entity.player.levelup",
                    pumpkin_data::sound::Sound::EntityChickenEgg => "minecraft:entity.chicken.egg",
                    _ => return None,
                };
                Some(add(Object::Identifier(name.to_owned())))
            }
            _ => None,
        },
        ("SoundEvent", "instanceof") => Some(i64::from(matches!(
            get(receiver),
            Some(Object::SoundEvent(_) | Object::Sound(_) | Object::Inert)
        ))),
        // An inert object stands for the server's object of the type the mod's code expects of
        // it (a sound, a value provider, a block set type): it passes that type's test, which is
        // the cast after the call that made it.
        // shortcut: an `instanceof` that tells such types apart is true for each; give the
        // object its own kind when a mod branches on one.
        (_, "instanceof") if matches!(get(receiver), Some(Object::Inert)) => Some(1),
        // The vanilla superclass's constructor of a mod's hosted object no model serves (a tree
        // grower's name and features): the object stays the mod's.
        // shortcut: the superclass's state (what a tree grower grows) is not kept; model the
        // class when a mod's object needs it.
        (_, "pumpkin$super") => Some(0),
        (_, "valueOf")
            if slot.descriptor.starts_with("(Ljava/lang/String;)L")
                && (class == "RecipeBookCategories"
                    || pumpkin_hybrid_compat::aot::general_runtime::server_is_a(&slot.class, "java/lang/Enum")) =>
        {
            let value = read_string(arguments.first().copied().unwrap_or(0))?;
            let class = slot.class.clone();
            Some(constant(Object::ServerConstant(class.clone(), value.clone()), move |known| {
                matches!(known, Object::ServerConstant(c, n) if *c == class && *n == value)
            }))
        }
        // A constant of the server's own type that no model serves: the same object for the
        // same field, of its class.
        // shortcut: its methods (`name`, `ordinal`…) stay unserved; model the enum when a mod
        // reads one.
        // Also a holder constant of such a class (`Potions.WATER`): the holder by its field.
        (_, field)
            if field.starts_with("static.")
                && (slot.descriptor == format!("()L{};", slot.class) || slot.descriptor == "()Lnet/minecraft/core/Holder;")
                && slot.class.starts_with("net/minecraft/") =>
        {
            let (class, name) = (slot.class.clone(), field[7..].to_owned());
            Some(constant(Object::ServerConstant(class.clone(), name.clone()), |known| {
                matches!(known, Object::ServerConstant(c, n) if *c == class && *n == name)
            }))
        }
        // A JDK interface (`Comparable`, `Iterable`) of a server object: its server class's.
        (_, "instanceof" | "instanceof.hosted") if slot.class.starts_with("java/") => {
            let class = match get(receiver)? {
                Object::Direction(_) => "net/minecraft/core/Direction".to_owned(),
                Object::BuiltInRegistry(_) => "net/minecraft/core/Registry".to_owned(),
                Object::ItemSet(_) => "net/minecraft/core/HolderSet".to_owned(),
                Object::ServerConstant(class, _) => class,
                Object::ListTag(_) => {
                    return Some(matches!(class, "List" | "Collection" | "Iterable").into());
                }
                _ => return None,
            };
            Some(i64::from(pumpkin_hybrid_compat::aot::general_runtime::server_is_a(&class, &slot.class)))
        }
        ("ParticleOptions" | "ParticleType", "instanceof") if matches!(get(receiver), Some(Object::BlockParticle(..))) => {
            Some(i64::from(slot.class.ends_with("/ParticleOptions")))
        }
        (_, "instanceof" | "instanceof.hosted") if matches!(get(receiver), Some(Object::ServerConstant(..))) => {
            let Some(Object::ServerConstant(mut class, _)) = get(receiver) else { return None };
            // `ParticleTypes`'s constants are of the class without options, or of a type with them.
            if class == "net/minecraft/core/particles/ParticleTypes" {
                if slot.class == "net/minecraft/core/particles/ParticleOptions" {
                    return Some(1);
                }
                class = "net/minecraft/core/particles/SimpleParticleType".into();
            }
            Some(i64::from(class == slot.class || pumpkin_hybrid_compat::aot::general_runtime::server_is_a(&class, &slot.class)))
        }
        // A mod's block or item: its class (the mod's, or the vanilla one it was made as) and
        // that class's hierarchy.
        (_, "instanceof") => {
            let made = match get(receiver)? {
                Object::ModBlock(index) => deferred::block_class(index)?,
                Object::ModItem(index) => items::item_class(index)?,
                Object::EngineBlockEntity(entity, _) => return Some(block_entities::is_a(&entity, class).into()),
                _ => return None,
            };
            Some(i64::from(MODULE.get()?.hosted_is_a(&made, &slot.class)))
        }
        // A block's sound type made of the mod's sound events: only the client plays them.
        ("SoundType", "<init>") => Some(add(Object::Inert)),
        // Vanilla's sound events, and the block set and wood types of a mod's doors, trapdoors
        // and signs: what they name only the client plays and draws.
        ("SoundEvents", field) if field.starts_with("static.") => {
            let path = field[7..].to_ascii_lowercase().replace('_', ".");
            Some(add(Object::SoundEvent(format!("minecraft:{path}"))))
        }
        ("BlockSetType" | "WoodType", "<init>") => Some(add(Object::Inert)),
        ("WoodType", "register") => Some(arguments[0]),
        // `FastColor.ARGB32.color(alpha, red, green, blue)`: the packed colour, as Minecraft's.
        ("FastColor$ARGB32", "color") if slot.descriptor == "(IIII)I" => {
            let [alpha, red, green, blue] = [0, 1, 2, 3].map(|at| arguments[at] as i32);
            Some(i64::from(alpha << 24 | red << 16 | green << 8 | blue))
        }
        _ => None,
    }
}

/// The slots a `NeighborNotifyEvent` listener calls on every notification, or a feature on every
/// block it looks at, or a creature on every tick, answered before the stages, which cost
/// microseconds each: no stage answers them otherwise for these receivers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    /// Not one of them.
    Cold,
    DirectionInstance,
    DirectionName,
    DirectionOrdinal,
    DirectionHorizontal,
    LevelInstance,
    LevelClient,
    BlocksField,
    GetBlockState,
    BlockTagsField,
    FluidTagsField,
    StateIs,
    StateInstance,
    BlockInstance,
    BlockClassInstance,
    GameTime,
    DimensionType,
    FluidEmpty,
    FluidType,
    StateAir,
    GetFluidState,
    FluidIs,
    HolderInstance,
    HolderIs,
    StateBlock,
    StateSolid,
    StackInstance,
    IdentifierText,
    UltraWarm,
    CollisionRuleField,
    LoaderInstance,
    LoaderEnvironment,
    EnvironmentOrdinal,
    Random,
    StackEmpty,
    StacksMatch,
    StackCopy,
    StateValue,
    LevelQuery,
    FluidQuery,
    EmptyText,
    IdentifierPath,
}

impl Hot {
    fn of(full: &str, class: &str, name: &str) -> Self {
        match (class, name) {
            ("Direction", "instanceof") => Self::DirectionInstance,
            ("Direction", "name") => Self::DirectionName,
            ("Direction", "ordinal") => Self::DirectionOrdinal,
            ("Direction", "get2DDataValue") => Self::DirectionHorizontal,
            ("IServerLevel" | "ServerLevel" | "Level", "instanceof") => Self::LevelInstance,
            ("ServerLevel" | "Level", "isClientSide" | "get.isClientSide") => Self::LevelClient,
            ("Blocks", field) if field.starts_with("static.") => Self::BlocksField,
            ("BlockTags", field) if field.starts_with("static.") => Self::BlockTagsField,
            ("FluidTags", field) if field.starts_with("static.") => Self::FluidTagsField,
            ("BlockState", "is") => Self::StateIs,
            ("BlockState", "instanceof") => Self::StateInstance,
            ("Block" | "BlockBehaviour", "instanceof") => Self::BlockInstance,
            ("ServerLevel" | "Level", "getGameTime") => Self::GameTime,
            ("ServerLevel" | "Level", "dimensionType") => Self::DimensionType,
            ("FluidState", "isEmpty") => Self::FluidEmpty,
            ("FluidState", "getType") => Self::FluidType,
            ("BlockState", "isAir") => Self::StateAir,
            ("FluidState", "is") => Self::FluidIs,
            ("Holder", "instanceof") => Self::HolderInstance,
            ("Holder" | "Holder$Reference", "is") => Self::HolderIs,
            ("BlockState", "getBlock") => Self::StateBlock,
            ("BlockState" | "BlockBehaviour$BlockStateBase", "isSolid") => Self::StateSolid,
            ("ItemStack", "instanceof") => Self::StackInstance,
            ("Identifier", "toString") => Self::IdentifierText,
            ("DimensionType", "ultraWarm") => Self::UltraWarm,
            ("Team$CollisionRule", field) if field.starts_with("static.") => Self::CollisionRuleField,
            ("FabricLoader", "getInstance") => Self::LoaderInstance,
            ("FabricLoader", "getEnvironmentType") => Self::LoaderEnvironment,
            ("BlockState" | "BlockBehaviour$BlockStateBase" | "ServerLevel" | "Level", "getFluidState") => Self::GetFluidState,
            (_, "getBlockState") => Self::GetBlockState,
            ("EnvType", "ordinal") => Self::EnvironmentOrdinal,
            ("RandomSource", "nextInt" | "nextFloat" | "nextDouble" | "nextBoolean" | "nextLong" | "nextGaussian") => Self::Random,
            ("ItemStack", "isEmpty") => Self::StackEmpty,
            ("ItemStack", "matches") => Self::StacksMatch,
            ("ItemStack", "copy") => Self::StackCopy,
            ("HostLevel", "entities" | "collisions" | "any" | "border") => Self::LevelQuery,
            ("FluidState", "getTags" | "getHeight" | "getFlow") => Self::FluidQuery,
            ("Component", "empty") if full.starts_with("net/minecraft/") => Self::EmptyText,
            ("Identifier", "getPath") => Self::IdentifierPath,
            ("BlockState" | "StateHolder", "getValue") => Self::StateValue,
            (_, "instanceof") if full.starts_with("net/minecraft/world/level/block/") => Self::BlockClassInstance,
            _ => Self::Cold,
        }
    }
}

/// What every call asks about its slot's names, found once.
struct Known {
    full: &'static str,
    name: &'static str,
    descriptor: &'static str,
    /// Where the class's own name starts.
    short: usize,
    hot: Hot,
    /// For a level as its receiver, when the class is an interface vanilla's `ServerLevel` implements.
    hot_of_level: Option<Hot>,
    /// `equals` and `hashCode` of a value or of any server object.
    identity: bool,
    /// Whether the module may be given to another thread, or collected, at this call.
    between: bool,
    /// A static field that holds an object.
    constant: bool,
    /// The answer to it when it lasts, 0 until it is known.
    kept: std::sync::atomic::AtomicI64,
}

impl Known {
    fn new(slot: &'static HostSlot) -> Self {
        let (full, name) = (slot.class.as_str(), slot.name.as_str());
        let short = full.rfind('/').map_or(0, |at| at + 1);
        let class = &full[short..];
        // A level answers through each interface vanilla's `ServerLevel` implements.
        let of_level = matches!(
            class,
            "WorldGenLevel"
                | "ServerLevelAccessor"
                | "LevelAccessor"
                | "LevelReader"
                | "BlockGetter"
                | "LevelWriter"
                | "LevelHeightAccessor"
                | "CommonLevelAccessor"
                | "LevelTimeAccess"
                | "BlockAndTintGetter"
                | "CollisionGetter"
                | "PathNavigationRegion"
                | "EntityGetter"
                | "LevelSimulatedReader"
                | "SignalGetter"
        );
        Self {
            full,
            name,
            descriptor: &slot.descriptor,
            short,
            hot: Hot::of(full, class, name),
            hot_of_level: of_level.then(|| Hot::of(full, "ServerLevel", name)),
            identity: (full == "java/lang/Object" || matches!(class, "Identifier" | "Block" | "BlockState" | "Item"))
                && matches!(name, "equals" | "hashCode"),
            between: !(full == "java/lang/Object" || matches!(name, "compareTo" | "equals" | "hashCode" | "toString")),
            constant: name.starts_with("static.") && slot.descriptor.ends_with(';'),
            kept: std::sync::atomic::AtomicI64::new(0),
        }
    }

    fn class(&self) -> &'static str {
        &self.full[self.short..]
    }

    /// Keeps the answer to a static field whose object lasts: the field is final, and Java gives
    /// the same object each time.
    fn keep(&self, answer: i64) {
        if self.constant && answer != 0 && handle_of(answer).is_some_and(stays) {
            self.kept.store(answer, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Whether the object of `handle` lasts as long as the process already.
fn lasts(handle: u64) -> bool {
    handle >= pumpkin_hybrid_compat::aot::general_runtime::CODED
        || handle.checked_sub(CONSTANT).is_some_and(|at| {
            let constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
            constants.all.get(at as usize).is_some_and(|known| known.1 == 0 && !matches!(known.0, Object::Inert))
        })
}

/// Whether the object of `handle` lasts as long as the process, made to when a run added it.
fn stays(handle: u64) -> bool {
    use pumpkin_hybrid_compat::aot::general_runtime::CODED;
    if handle >= CODED {
        return true;
    }
    let Some(at) = handle.checked_sub(CONSTANT) else { return false };
    let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
    constants.found(at as usize, |known| !matches!(known, Object::Inert)) && {
        constants.all[at as usize].1 = 0;
        true
    }
}

/// `None` goes on through the stages.
fn hot(known: &Known, hot: Hot, this: Option<&Object>, arguments: &[i64]) -> Option<i64> {
    Some(match (hot, this) {
        (Hot::DirectionInstance, Some(this)) => matches!(this, Object::Direction(_)).into(),
        (Hot::DirectionName, Some(Object::Direction(side))) => direction_name(*side),
        (Hot::DirectionOrdinal, Some(Object::Direction(side))) => i64::from(*side as u8),
        // Vanilla's horizontal index: south, west, north, east; -1 up or down.
        (Hot::DirectionHorizontal, Some(Object::Direction(side))) => match side {
            BlockDirection::South => 0,
            BlockDirection::West => 1,
            BlockDirection::North => 2,
            BlockDirection::East => 3,
            BlockDirection::Up | BlockDirection::Down => -1,
        },
        (Hot::LevelInstance, Some(this)) => {
            matches!(this, Object::World(_)).into()
        }
        (Hot::LevelClient, Some(Object::World(_))) => 0,
        // `Blocks.STONE` and the like: the block of that name.
        (Hot::BlocksField, _) => {
            block(Block::from_name(&format!("minecraft:{}", known.name[7..].to_lowercase()))?)
        }
        (Hot::GetBlockState, Some(Object::GenLevel(region))) => {
            let at = position(argument(arguments[0]))?;
            // SAFETY: the region is lent for the placement that made the object.
            state(unsafe { &**region }.block_state(&at.0).as_raw())
        }
        (Hot::BlockTagsField, _) => {
            add(Object::Tag("minecraft:block", format!("minecraft:{}", known.name[7..].to_lowercase())))
        }
        (Hot::FluidTagsField, _) => {
            add(Object::Tag("minecraft:fluid", format!("minecraft:{}", known.name[7..].to_lowercase())))
        }
        (Hot::GetBlockState, Some(Object::World(world))) => {
            state(world.get_block_state_id(&position(argument(arguments[0]))?).as_raw())
        }
        (Hot::GetFluidState, Some(Object::World(world))) => {
            add(Object::FluidState(fluid_of(world.get_block_state_id(&position(argument(arguments[0]))?))))
        }
        (Hot::StateIs, Some(Object::State(id))) => {
            let of = Block::from_state_id(BlockStateId::from_raw(*id)?).id;
            match argument(arguments[0])? {
                Object::Tag("minecraft:block", tag) => {
                    items::tagged(pumpkin_data::tag::RegistryKey::Block, of.as_u16(), &tag).into()
                }
                Object::Block(other) => (of == other.id).into(),
                _ => return None,
            }
        }
        (Hot::StateInstance, Some(Object::State(_))) => 1,
        (Hot::BlockInstance, Some(Object::Block(_))) => 1,
        // A vanilla block's class and interfaces below `Block`, as 26.3 makes it.
        (Hot::BlockClassInstance, Some(Object::Block(block))) => {
            block_classes(block.name).contains(&known.class()).into()
        }
        (Hot::GameTime, Some(Object::World(world))) => world.get_world_age(),
        (Hot::DimensionType, Some(Object::World(world))) => add(Object::LevelDimension(world.clone())),
        (Hot::FluidEmpty, Some(Object::FluidState(fluid))) => {
            (fluid.id == pumpkin_data::fluid::Fluid::EMPTY.id).into()
        }
        (Hot::FluidType, Some(Object::FluidState(fluid))) => {
            constant(Object::Fluid(fluid), |known| matches!(known, Object::Fluid(other) if other.id == fluid.id))
        }
        (Hot::StateAir, Some(Object::State(id))) => BlockStateId::from_raw(*id)?.to_state().is_air().into(),
        (Hot::GetFluidState, Some(Object::State(id))) => {
            add(Object::FluidState(fluid_of(BlockStateId::from_raw(*id)?)))
        }
        (Hot::FluidIs, Some(Object::FluidState(fluid))) => {
            let Some(Object::Tag("minecraft:fluid", tag)) = argument(arguments[0]) else { return None };
            items::tagged(pumpkin_data::tag::RegistryKey::Fluid, fluid.id, &tag).into()
        }
        (Hot::HolderInstance, Some(Object::BiomeHolder(_) | Object::BlockHolder(_) | Object::ItemHolder(_))) => 1,
        (Hot::HolderIs, Some(Object::BiomeHolder(id))) => {
            let biome = pumpkin_data::biome_registry::by_id(*id)?.registry_id;
            match argument(arguments[0])? {
                Object::Tag(_, tag) => {
                    pumpkin_data::biome_tags::get(&tag).is_some_and(|found| found.ids.contains(&u16::from(*id))).into()
                }
                Object::Identifier(other) | Object::ResourceKey(other) => {
                    let own = if biome.contains(':') { Some(other.as_str()) } else { other.strip_prefix("minecraft:") };
                    (own == Some(biome)).into()
                }
                _ => return None,
            }
        }
        (Hot::StateBlock, Some(Object::State(id))) => {
            block(Block::from_state_id(BlockStateId::from_raw(*id)?))
        }
        (Hot::StateSolid, Some(Object::State(id))) => {
            BlockStateId::from_raw(*id)?.to_state().is_solid().into()
        }
        (Hot::StackInstance, Some(Object::Stack(_) | Object::HandStack(..))) => 1,
        (Hot::IdentifierText, Some(Object::Identifier(id))) => string(id),
        (Hot::UltraWarm, Some(Object::LevelDimension(world))) => {
            world.dimension.minecraft_name.ends_with("nether").into()
        }
        (Hot::CollisionRuleField, None) => level::named(known.full, &known.name[7..]),
        (Hot::LoaderInstance, _) => constant(Object::Loader, |known| matches!(known, Object::Loader)),
        (Hot::LoaderEnvironment, _) => constant(Object::EnvType(false), |known| matches!(known, Object::EnvType(false))),
        (Hot::EnvironmentOrdinal, Some(Object::EnvType(client))) => i64::from(!client),
        (Hot::Random, Some(Object::LevelRandom)) => return items::serve((known.full, "RandomSource", known.name, known.descriptor), this.cloned(), arguments).flatten(),
        (Hot::Random, Some(Object::Random(_) | Object::OwnedRandom(_))) => {
            return end_city::serve("RandomSource", known.name, this.cloned(), arguments).flatten();
        }
        (Hot::StackEmpty, Some(stack @ (Object::Stack(_) | Object::HandStack(..)))) => {
            items::with_stack(stack, |stack| i64::from(stack.is_empty()))?
        }
        (Hot::StacksMatch, None) => {
            let (one, other) = (argument(arguments[0])?, argument(arguments[1])?);
            items::with_stack(&one, |one| {
                items::with_stack(&other, |other| {
                    let empty = one.is_empty() && other.is_empty();
                    i64::from(empty || one.item_count == other.item_count && one.are_items_and_components_equal(other))
                })
            })??
        }
        (Hot::StackCopy, Some(stack @ (Object::Stack(_) | Object::HandStack(..)))) => {
            add(Object::Stack(Rc::new(RefCell::new(items::with_stack(stack, ItemStack::clone)?))))
        }
        (Hot::LevelQuery, None) | (Hot::FluidQuery, Some(Object::FluidState(_))) => {
            return level::serve((known.class(), known.name, known.descriptor), this, arguments).flatten();
        }
        (Hot::EmptyText, None) => return texts::serve((known.full, known.class(), known.name, known.descriptor), None, arguments).flatten(),
        (Hot::IdentifierPath, Some(Object::Identifier(id))) => string(id.split_once(':').map_or(id, |(_, path)| path)),
        (Hot::StateValue, Some(Object::State(id))) => state_value(BlockStateId::from_raw(*id)?, argument(arguments[0])?)?,
        _ => return None,
    })
}

/// `Direction.name()`: the constant's name.
fn direction_name(side: BlockDirection) -> i64 {
    string(&format!("{side:?}").to_uppercase())
}

/// `Mth`'s draws between two bounds, on the caller's random source.
fn mth_random(name: &str, descriptor: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let draw = |descriptor: &str, bound: &[i64]| {
        let slot = HostSlot {
            class: "net/minecraft/util/RandomSource".to_owned(),
            name: name.to_owned(),
            descriptor: descriptor.to_owned(),
        };
        serve_slot(&slot, handle_of(arguments[0]), bound)
    };
    Some(match (name, descriptor) {
        ("nextInt", "(Lnet/minecraft/util/RandomSource;II)I") => {
            let (low, high) = (arguments[1] as i32, arguments[2] as i32);
            if low >= high {
                Some(arguments[1])
            } else {
                let bound = high.wrapping_sub(low).wrapping_add(1);
                draw("(I)I", &[i64::from(bound)]).map(|drawn| i64::from((drawn as i32).wrapping_add(low)))
            }
        }
        ("nextFloat", "(Lnet/minecraft/util/RandomSource;FF)F") => {
            let (low, high) = (float(arguments[1]), float(arguments[2]));
            if low >= high {
                Some(arguments[1])
            } else {
                draw("()F", &[]).map(|drawn| i64::from((float(drawn) * (high - low) + low).to_bits()))
            }
        }
        ("nextDouble", "(Lnet/minecraft/util/RandomSource;DD)D") => {
            let (low, high) = (f64::from_bits(arguments[1] as u64), f64::from_bits(arguments[2] as u64));
            if low >= high {
                Some(arguments[1])
            } else {
                draw("()D", &[]).map(|drawn| (f64::from_bits(drawn as u64) * (high - low) + low).to_bits() as i64)
            }
        }
        _ => return None,
    })
}

fn serve_slot(slot: &HostSlot, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    serve_noted(slot, known(slot), receiver, arguments)
}

fn serve_noted(slot: &HostSlot, noted: Option<&'static Known>, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    let made;
    let known = if let Some(known) = noted {
        known
    } else {
        // SAFETY: only this call reads it, and `slot` outlives the call.
        made = Known::new(unsafe { &*std::ptr::from_ref(slot) });
        &made
    };
    let kept = known.kept.load(std::sync::atomic::Ordering::Acquire);
    if kept != 0 {
        return Some(kept);
    }
    let tagged = matches!(known.hot, Hot::StateIs | Hot::FluidIs | Hot::HolderIs)
        .then(|| TagAnswer::of(receiver?, handle_of(*arguments.first()?)?))
        .flatten();
    if let Some(answer) = tagged.as_ref().and_then(TagAnswer::known) {
        return Some(answer.into());
    }
    let this = get(receiver);
    let of_level = known.hot_of_level.filter(|_| matches!(this, Some(Object::World(_))));
    let (class, fast) = of_level.map_or((known.class(), known.hot), |hot| ("ServerLevel", hot));
    let name = known.name;
    if known.identity {
        return identity(name, receiver?, &this?, arguments);
    }
    if fast != Hot::Cold
        && let Some(answer) = hot(known, fast, this.as_ref(), arguments)
    {
        known.keep(answer);
        if let Some(tagged) = tagged {
            tagged.keep(answer != 0);
        }
        return Some(answer);
    }
    let answer = serve_stages(slot, class, receiver, this, arguments)?;
    known.keep(answer);
    Some(answer)
}

/// Whether a state's block, a fluid or a biome is in a tag, which creatures ask tens of millions of
/// times. The tags of those three do not change once the server started: a reload only replaces
/// the items'.
struct TagAnswer(u64);

/// Set when the server started.
static TAGS_SETTLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const TAG_ANSWERS: usize = 1 << 11;

thread_local! {
    /// The question with its answer in the lowest bit, 0 for none.
    static TAGS_ANSWERED: Box<[Cell<u64>]> = vec![const { Cell::new(0) }; TAG_ANSWERS].into();
}

impl TagAnswer {
    /// For a server object with a coded handle and a constant.
    fn of(receiver: u64, tag: u64) -> Option<Self> {
        use pumpkin_hybrid_compat::aot::general_runtime::CODED;
        let of = receiver.checked_sub(CODED)?;
        let tag = tag.checked_sub(CONSTANT).filter(|_| tag < CODED)?;
        Some(Self(tag << 24 | of << 2 | 2))
    }

    fn place(&self) -> usize {
        (self.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 53) as usize
    }

    fn known(&self) -> Option<bool> {
        let kept = TAGS_ANSWERED.with(|answers| answers[self.place()].get());
        (kept & !1 == self.0).then_some(kept & 1 != 0)
    }

    fn keep(&self, answer: bool) {
        // Only a constant that lasts: another's place may be a different tag's later.
        if TAGS_SETTLED.load(std::sync::atomic::Ordering::Relaxed) && lasts(CONSTANT + (self.0 >> 24)) {
            TAGS_ANSWERED.with(|answers| answers[self.place()].set(self.0 | u64::from(answer)));
        }
    }
}

/// What is known about one of the module's slots; `None` for one the server made for a call.
fn known(slot: &HostSlot) -> Option<&'static Known> {
    // SAFETY: `slot_note` gives a note only to the module's own slots, which live for the process.
    pumpkin_hybrid_compat::aot::general_runtime::slot_note(slot, || Known::new(unsafe { &*std::ptr::from_ref(slot) }))
}

#[allow(clippy::too_many_lines)]
fn serve_stages(slot: &HostSlot, class: &str, receiver: Option<u64>, this: Option<Object>, arguments: &[i64]) -> Option<i64> {
    let name = slot.name.as_str();
    // A JDK interface (`Comparable`) is no hosted class: the server's own objects answer it.
    if name == "instanceof.hosted" && !slot.class.starts_with("java/") {
        return items::hosted_instance(&slot.class, &this?);
    }
    // What the mod calls on its own block or item and more than one of its classes declares.
    if let Some(module) = MODULE.get()
        && let Some(own) = match &this {
            Some(Object::ModBlock(index)) => deferred::block_class(*index),
            Some(Object::ModItem(index)) => items::item_class(*index),
            _ => None,
        }
        // Or else the default of the mod's interface the call names.
        // shortcut: not one an interface in between overrides; look those up when a mod has one.
        && let Some(class) = std::iter::successors(Some(own.as_str()), |class| module.hosted_super(class))
            .filter(|_| module.is_hosted(&slot.class) || module.hosted_is_a(&own, &slot.class))
            .chain([slot.class.as_str()])
            .find(|class| module.has(class, name, &slot.descriptor))
    {
        let words: Vec<i64> = receiver.map(wrap).into_iter().chain(arguments.iter().copied()).collect();
        return match module.call(class, name, &slot.descriptor, &words) {
            Ok((0, result)) => Some(result),
            other => {
                warn(&format!("{class}.{name} falló: {:?}", other.map(|(status, _)| status)));
                None
            }
        };
    }
    // No entity of the server's is a `Collection`.
    if name == "instanceof.hosted" && slot.class.starts_with("java/util/") && matches!(this, Some(Object::Entity(_) | Object::Player(_))) {
        return Some(0);
    }
    if slot.class.starts_with("org/graalvm/polyglot/") {
        return polyglot::serve(class, name, this.as_ref(), arguments);
    }
    if let Some(answer) = blocks::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = loot::serve(class, name, receiver, this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = hives::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = level::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = dispensers::serve((class, name), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = statistics::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = statistics::advancement((class, name), this.as_ref(), arguments) {
        return Some(answer);
    }
    if let Some(answer) = living::serve((class, name), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = bodies::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = deferred::serve((&slot.class, class, name, &slot.descriptor), this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = block_entities::serve((&slot.class, class, name, &slot.descriptor), this.clone(), arguments) {
        return answer;
    }
    // Only NeoForge serves its events: their getters skip the stages before it.
    if let Some(Object::NeoEvent(_)) = this
        && let Some(module) = MODULE.get()
        && let Some(answer) = neoforge::serve(module, (&slot.class, class, name, &slot.descriptor), this.clone(), arguments)
    {
        return answer;
    }
    if let Some(module) = MODULE.get()
        && let Some(answer) = saved_data::serve(module, class, name, this.as_ref(), arguments)
    {
        return answer;
    }
    if let Some(answer) = codecs::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = engine_hooks::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = texts::serve((&slot.class, class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = menus::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = items::serve(
        (&slot.class, class, name, &slot.descriptor),
        this.clone(),
        arguments,
    ) {
        return answer;
    }
    if class == "Mth" {
        if let Some(answer) = mth::serve(name, &slot.descriptor, arguments) {
            return Some(answer);
        }
        if let Some(answer) = mth_random(name, &slot.descriptor, arguments) {
            return answer;
        }
    }
    if let Some(answer) = entities::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = files::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = networking::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = game_rules::serve(class, name, &slot.descriptor, arguments) {
        return answer;
    }
    if let Some(answer) = fabric_registries::serve((class, name, &slot.descriptor), this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = resources::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    // A mod's futures; Bukkit's, made by the server for a plugin, stay `bukkit`'s.
    if matches!(this, None | Some(Object::ModFuture(_)))
        && let Some(answer) = futures::serve(class, name, this.clone(), arguments)
    {
        return answer;
    }
    if let Some(answer) = features::serve((class, name, &slot.descriptor), this.as_ref(), arguments) {
        return answer;
    }
    if let Some(answer) = biome_modifications::serve((class, name), this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = end_city::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = components::serve(class, name, this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = hosted_objects::serve((&slot.class, class, name, &slot.descriptor), this.clone(), arguments) {
        return answer;
    }
    if let Some(answer) = streams::serve(class, name, &slot.descriptor, this.clone(), arguments) {
        return Some(answer);
    }
    if let Some(module) = MODULE.get()
        && let Some(answer) = collective::serve(
            module,
            (class, name, &slot.descriptor),
            this.clone(),
            arguments,
        )
    {
        return answer;
    }
    if let Some(module) = MODULE.get()
        && neoforge::installed()
        && let Some(answer) = neoforge::serve(module, (&slot.class, class, name, &slot.descriptor), this.clone(), arguments)
    {
        return answer;
    }
    if let Some(module) = MODULE.get()
        && let Some(answer) = forge_config::serve(
            module,
            (class, name, &slot.descriptor),
            this.clone(),
            arguments,
        )
    {
        return answer;
    }
    Some(match (class, name) {
        ("CallbackInfo" | "CallbackInfoReturnable", "cancel") => match this? {
            Object::Callback(cancelled) => {
                cancelled.set(true);
                0
            }
            Object::Returnable(state) => {
                state.borrow_mut().0 = true;
                0
            }
            _ => return None,
        },
        // Mixin's `setReturnValue` cancels the method with the value.
        ("CallbackInfoReturnable", "setReturnValue") => match this? {
            Object::Returnable(state) => {
                *state.borrow_mut() = (true, arguments[0]);
                0
            }
            _ => return None,
        },
        ("CallbackInfoReturnable", "getReturnValue") => match this? {
            Object::Returnable(state) => state.borrow().1,
            _ => return None,
        },
        ("IServerLevel" | "ServerLevel" | "Level", "instanceof") => {
            matches!(this, Some(Object::World(_))).into()
        }
        // A level's game time is its age in ticks; the server's levels are never the client's.
        ("Level" | "ServerLevel" | "LevelReader" | "LevelAccessor" | "WorldGenLevel" | "LevelTimeAccess", "getGameTime") => {
            match this? {
                Object::World(world) => world.get_world_age(),
                _ => return None,
            }
        }
        // The level's own random, one per thread as vanilla's is the server thread's.
        // shortcut: seeded per thread, not from the world; upgrade when a mod needs its sequence.
        ("ServerLevel", "getRandom") | ("Entity" | "LivingEntity" | "Player" | "ServerPlayer", "getRandom") => {
            thread_local! {
                static LEVEL_RANDOM: std::cell::UnsafeCell<RandomGenerator> = std::cell::UnsafeCell::new(
                    RandomGenerator::Xoroshiro(pumpkin_util::random::xoroshiro128::Xoroshiro::from_seed(
                        pumpkin_util::random::get_seed(),
                    )),
                );
            }
            add(Object::Random(LEVEL_RANDOM.with(std::cell::UnsafeCell::get)))
        }
        ("DataFixTypes", field) if field.starts_with("static.") => add(Object::Inert),
        ("CompoundTag", "static.CODEC") => constant(Object::CompoundCodec, |known| matches!(known, Object::CompoundCodec)),
        ("StructureManager" | "Level" | "ServerLevel" | "LevelReader" | "LevelAccessor" | "WorldGenLevel", "registryAccess") => {
            match this? {
                Object::World(_) => constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess)),
                _ => return None,
            }
        }
        ("Entity" | "LivingEntity" | "Mob" | "Player" | "ServerPlayer", "registryAccess") => match this? {
            Object::Player(_) | Object::Entity(_) => {
                constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess))
            }
            _ => return None,
        },
        // shortcut: static registry access shares the host's empty/built-in RegistryAccess view.
        ("RegistryAccess", "fromRegistryOfRegistries") => {
            constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess))
        }
        ("RegistryAccess" | "RegistryAccess$Frozen" | "HolderLookup$Provider", "instanceof") => {
            matches!(this, Some(Object::RegistryAccess)).into()
        }
        ("Level" | "ServerLevel" | "LevelReader" | "LevelAccessor", "isLoaded") => match this? {
            Object::World(world) => world.is_loaded(&position(argument(arguments[0]))?).into(),
            _ => return None,
        },
        ("Level" | "ServerLevel" | "LevelReader" | "LevelAccessor" | "WorldGenLevel", "isClientSide") => {
            match this? {
                Object::World(_) => 0,
                _ => return None,
            }
        }
        ("MinecraftServer", "instanceof") => matches!(this, Some(Object::Server(_))).into(),
        // Fabric API's events the server serves, and those it ignores.
        ("Event", "instanceof") => matches!(
            this,
            Some(Object::LifecycleEvent(_) | Object::CommandEvent | Object::Inert)
        )
        .into(),
        ("BlockState", "instanceof") => matches!(this, Some(Object::State(_))).into(),
        ("Block", "instanceof") => matches!(this, Some(Object::Block(_) | Object::ModBlock(_))).into(),
        ("Heightmap$Types", field) if field.starts_with("static.") => {
            let Some(name) = HEIGHTMAP_TYPES.iter().find(|name| **name == &field[7..]) else {
                return None;
            };
            heightmap_type(name)
        }
        ("Heightmap$Types", "isOpaque") => match this? {
            Object::HeightmapType(name) => constant(Object::OpaquePredicate(name), |known| {
                matches!(known, Object::OpaquePredicate(other) if *other == name)
            }),
            _ => return None,
        },
        // An item tag by its field in `ItemTags`.
        ("ItemTags", field) if field.starts_with("static.") => {
            add(Object::Tag("minecraft:item", format!("minecraft:{}", field[7..].to_lowercase())))
        }
        // The tags of what a mod's entities read, by their fields.
        ("EntityTypeTags" | "DamageTypeTags" | "PoiTypeTags", field) if field.starts_with("static.") => {
            let registry = match class {
                "EntityTypeTags" => "minecraft:entity_type",
                "DamageTypeTags" => "minecraft:damage_type",
                _ => "minecraft:point_of_interest_type",
            };
            add(Object::Tag(registry, format!("minecraft:{}", field[7..].to_lowercase())))
        }
        ("Block", "static.BLOCK_STATE_REGISTRY") => {
            const MAPPER: &str = "net/minecraft/core/IdMapper";
            constant(Object::ServerConstant(MAPPER.to_owned(), name[7..].to_owned()), |known| {
                matches!(known, Object::ServerConstant(class, _) if class == MAPPER)
            })
        }
        // A biome tag by its field in `BiomeTags`.
        ("BiomeTags", field) if field.starts_with("static.") => {
            add(Object::Tag("minecraft:worldgen/biome", format!("minecraft:{}", field[7..].to_lowercase())))
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "is")
            if slot.descriptor == "(Lnet/minecraft/tags/TagKey;)Z" =>
        {
            let (Some(Object::State(id)), Some(Object::Tag("minecraft:block", tag))) =
                (this, argument(arguments[0]))
            else {
                return None;
            };
            items::tagged(pumpkin_data::tag::RegistryKey::Block, Block::from_state_id(BlockStateId::from_raw(id)?).id.as_u16(), &tag).into()
        }
        // shortcut: a flowing fluid counts as one step from its source; keep the block's state in
        // `FluidState` when a mod tells them apart.
        ("FluidState", "getAmount") => match this? {
            Object::FluidState(fluid) if fluid.id == pumpkin_data::fluid::Fluid::EMPTY.id => 0,
            Object::FluidState(fluid) => 7 + i64::from([pumpkin_data::fluid::Fluid::WATER.id, pumpkin_data::fluid::Fluid::LAVA.id].contains(&fluid.id)),
            _ => return None,
        },
        ("ServerLevel" | "Level", "scheduleTick") if slot.descriptor.contains("block/Block;I)") => {
            let (Some(world), Some(pos), Some(block)) = (
                world(this),
                position(argument(arguments[0])),
                argument(arguments[1]).and_then(|block| deferred::block_of(&block)),
            ) else {
                return None;
            };
            let delay = u8::try_from(arguments[2].max(0)).unwrap_or(u8::MAX);
            world.schedule_block_tick(block, pos, delay, pumpkin_world::tick::TickPriority::Normal);
            0
        }
        // `NormalNoise.createParity(firstOctave, amplitudes).create(random)`, by Pumpkin's
        // parity noise, the one its 26.3 generation uses; `get` as the noise's.
        ("NormalNoise", "createParity") if slot.descriptor.starts_with("(I[D)") => {
            let amplitudes: Vec<f64> = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[1])?
                .into_iter()
                .map(|bits| f64::from_bits(bits as u64))
                .collect();
            add(Object::NoiseParams(arguments[0] as i32, amplitudes.into()))
        }
        ("NormalNoise", "create") => {
            let Some(Object::NoiseParams(first, amplitudes)) = this else { return None };
            let noise = match argument(arguments[0])? {
                Object::OwnedRandom(random) => {
                    pumpkin_util::noise::perlin::NormalNoise::new(&mut *random.borrow_mut(), first, &amplitudes, false)
                }
                // SAFETY: the random is lent for the call that made the object.
                Object::Random(random) => {
                    pumpkin_util::noise::perlin::NormalNoise::new(unsafe { &mut *random }, first, &amplitudes, false)
                }
                _ => return None,
            };
            add(Object::Noise(Rc::new(noise)))
        }
        ("Noise" | "NormalNoise", "get") if slot.descriptor == "(DDD)F" => {
            use pumpkin_util::noise::perlin::Noise as _;
            let Some(Object::Noise(noise)) = this else { return None };
            let at = |word: i64| f64::from_bits(word as u64);
            i64::from(noise.get(at(arguments[0]), at(arguments[1]), at(arguments[2])).to_bits())
        }
        ("LegacyRandomSource", "<init>") => add(Object::OwnedRandom(Rc::new(RefCell::new(
            RandomGenerator::Legacy(pumpkin_util::random::legacy_rand::LegacyRand::from_seed(arguments[0] as u64)),
        )))),
        // `new WorldgenRandom(source)` draws from the source.
        ("WorldgenRandom", "<init>") => match argument(arguments[0])? {
            Object::OwnedRandom(_) | Object::Random(_) => arguments[0],
            _ => return None,
        },
        ("ServerLevel" | "Level", "scheduleTick") if slot.descriptor.contains("material/Fluid;I)") => {
            let (Some(world), Some(pos), Some(Object::Fluid(fluid))) =
                (world(this), position(argument(arguments[0])), argument(arguments[1]))
            else {
                return None;
            };
            let delay = u8::try_from(arguments[2].max(0)).unwrap_or(u8::MAX);
            world.schedule_fluid_tick(fluid, pos, delay, pumpkin_world::tick::TickPriority::Normal);
            0
        }
        ("ChunkHolder", "getLatestChunk") => match this? {
            Object::ChunkHolder(world, x, z) => add(Object::Chunk(world, x, z)),
            _ => return None,
        },
        ("LevelChunk" | "ChunkAccess", "instanceof") => matches!(this, Some(Object::Chunk(..))).into(),
        ("LevelChunk" | "ChunkAccess", "getPos") => match this? {
            Object::Chunk(_, x, z) => add(Object::ChunkPos(x, z)),
            _ => return None,
        },
        // The server's players are `ServerPlayer`s, and so `Player`s and `LivingEntity`s.
        ("ServerPlayer" | "Player" | "LivingEntity" | "Entity", "instanceof") if matches!(this, Some(Object::Player(_))) => 1,
        // An entity other than a player: what vanilla's classes of its type are.
        (
            "Entity" | "LivingEntity" | "Mob" | "PathfinderMob" | "AgeableMob" | "AbstractVillager"
            | "Villager" | "WanderingTrader" | "Merchant" | "Npc" | "Player" | "ServerPlayer",
            "instanceof",
        ) if matches!(this, Some(Object::Entity(_) | Object::Player(_))) => {
            // A player is none of the classes left here.
            let Some(Object::Entity(entity)) = this else { return Some(0) };
            let kind = entity.get_entity().entity_type.resource_name;
            let living = entity.get_living_entity().is_some();
            i64::from(match class {
                "Entity" => true,
                "LivingEntity" | "Mob" | "PathfinderMob" | "AgeableMob" => living,
                "AbstractVillager" | "Merchant" | "Npc" => {
                    matches!(kind, "villager" | "wandering_trader")
                }
                "Villager" => kind == "villager",
                "WanderingTrader" => kind == "wandering_trader",
                _ => false,
            })
        }
        ("Entity" | "LivingEntity" | "Mob", "getType") => match this? {
            Object::Entity(entity) => add(Object::EntityType(entity.get_entity().entity_type)),
            Object::Player(player) => add(Object::EntityType(pumpkin_core::entity::EntityBase::get_entity(player.as_ref()).entity_type)),
            _ => return None,
        },
        ("EntityType", "getKey") => match argument(arguments[0])? {
            Object::EntityType(kind) => add(Object::Identifier(format!("minecraft:{}", kind.resource_name))),
            Object::ModEntityType(kind) => add(Object::Identifier(entities::key(kind)?)),
            _ => return None,
        },
        ("Entity" | "LivingEntity" | "Mob", "hasCustomName") => match this? {
            Object::Entity(entity) => i64::from(entity.get_entity().custom_name.load().is_some()),
            Object::Player(player) => i64::from(pumpkin_core::entity::EntityBase::get_entity(player.as_ref()).custom_name.load().is_some()),
            _ => return None,
        },
        // Its custom name or its type's, in English as the server's language has it.
        ("Entity" | "LivingEntity" | "Mob", "getName") if matches!(this, Some(Object::Entity(_))) => {
            let Some(Object::Entity(entity)) = this else { return None };
            add(texts::text(entity.get_name()))
        }
        ("Entity" | "LivingEntity" | "Mob", "setCustomName") => {
            let entity: Arc<dyn pumpkin_core::entity::EntityBase> = match this? {
                Object::Entity(entity) => entity,
                Object::Player(player) => player,
                _ => return None,
            };
            match argument(arguments[0]) {
                Some(Object::Text(text)) => entity.get_entity().set_custom_name(text.borrow().clone()),
                None if arguments[0] == 0 => entity.get_entity().clear_custom_name(),
                _ => return None,
            }
            0
        }
        ("MinecraftServer" | "DedicatedServer", "isDedicatedServer" | "isRunning" | "isReady") => {
            1
        }
        ("MinecraftServer", "isSingleplayer") => 0,
        ("MinecraftServer", "isStopped") => match this? {
            // Its listeners run before Pumpkin ends the process: none sees it stopped.
            Object::Server(_) => 0,
            _ => return None,
        },
        ("Entity" | "LivingEntity" | "Mob" | "Player" | "ServerPlayer", "getStringUUID") => {
            string(&uuid_of(&this?)?.to_string())
        }
        ("Player" | "ServerPlayer", "getInventory") => match this? {
            Object::Player(player) => add(Object::Inventory(player)),
            _ => return None,
        },
        ("ServerPlayer" | "Player", "get.inventoryMenu") => match this? {
            Object::Player(player) => add(Object::InventoryMenu(player)),
            _ => return None,
        },
        // The client gets the inventory's slots, as vanilla's `sendAllDataToRemote`.
        ("InventoryMenu" | "AbstractContainerMenu", "sendAllDataToRemote") => match this? {
            Object::InventoryMenu(player) => {
                player.sync_inventory_to_client();
                0
            }
            _ => return None,
        },
        ("Player" | "ServerPlayer" | "LivingEntity", "getItemBySlot") => match (this?, argument(arguments[0])?) {
            (Object::Player(player), Object::Equipment(slot)) => {
                use pumpkin_data::data_component_impl::EquipmentSlot;
                let index = match slot {
                    "MAINHAND" => Some(player.inventory().get_selected_slot() as usize),
                    "OFFHAND" => player.inventory().equipment_slot_index(&EquipmentSlot::OFF_HAND),
                    "FEET" => player.inventory().equipment_slot_index(&EquipmentSlot::FEET),
                    "LEGS" => player.inventory().equipment_slot_index(&EquipmentSlot::LEGS),
                    "CHEST" => player.inventory().equipment_slot_index(&EquipmentSlot::CHEST),
                    "HEAD" => player.inventory().equipment_slot_index(&EquipmentSlot::HEAD),
                    _ => None,
                };
                let stack = index.map_or_else(
                    || pumpkin_data::item_stack::ItemStack::EMPTY.clone(),
                    |index| player.inventory().get_slot(index),
                );
                add(Object::Stack(Rc::new(RefCell::new(stack))))
            }
            _ => return None,
        },
        ("Entity" | "LivingEntity" | "Mob" | "Player" | "ServerPlayer", "isRemoved") => {
            let entity: Arc<dyn pumpkin_core::entity::EntityBase> = match this? {
                Object::Entity(entity) => entity,
                Object::Player(player) => player,
                _ => return None,
            };
            i64::from(entity.get_entity().is_removed())
        }
        // `addTag` and `removeTag` of the entity's scoreboard tags: whether they changed.
        ("Entity" | "LivingEntity" | "Mob" | "Player" | "ServerPlayer", "addTag" | "removeTag") => {
            let entity: Arc<dyn pumpkin_core::entity::EntityBase> = match this? {
                Object::Entity(entity) => entity,
                Object::Player(player) => player,
                _ => return None,
            };
            let tag = read_string(arguments[0])?;
            let mut tags = entity
                .get_entity()
                .scoreboard_tags
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Vanilla keeps at most 1024 tags.
            i64::from(if name == "addTag" {
                tags.len() < 1024 && tags.insert(tag)
            } else {
                tags.remove(&tag)
            })
        }
        ("Entity" | "LivingEntity" | "Mob", "level") if matches!(this, Some(Object::Entity(_))) => {
            let Some(Object::Entity(entity)) = this else { return None };
            add(Object::World(entity.get_entity().world.load_full()))
        }
        // The level's entities, players included, as the module's list.
        ("ServerLevel" | "Level", "getAllEntities") => {
            let world = world(this)?;
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for player in world.players.load().iter() {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, add(Object::Player(player.clone())))?;
            }
            for entity in world.entities.load().iter() {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, add(Object::Entity(entity.clone())))?;
            }
            list
        }
        ("LevelChunk" | "ChunkAccess", "getLevel") => match this? {
            Object::Chunk(world, ..) => add(Object::World(world)),
            _ => return None,
        },
        ("AABB", "<init>") if slot.descriptor.starts_with("(DDDDDD)") => {
            let at = |index: usize| f64::from_bits(arguments[index] as u64);
            add(Object::Aabb([at(0), at(1), at(2), at(3), at(4), at(5)]))
        }
        ("AABB", "instanceof") => matches!(this, Some(Object::Aabb(_))).into(),
        ("AABB", "get.minX" | "get.minY" | "get.minZ" | "get.maxX" | "get.maxY" | "get.maxZ") => {
            let Object::Aabb(corners) = this? else { return None };
            let at = ["get.minX", "get.minY", "get.minZ", "get.maxX", "get.maxY", "get.maxZ"].iter().position(|field| *field == name)?;
            corners[at].to_bits() as i64
        }
        ("Shapes", "block") => constant(Object::FullShape, |known| matches!(known, Object::FullShape)),
        ("VoxelShape", "bounds") => match this? {
            Object::FullShape => add(Object::Aabb([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])),
            // The box around all of them.
            Object::Shape(boxes) if !boxes.is_empty() => add(Object::Aabb(boxes.iter().fold(
                [f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN],
                |all, one| [all[0].min(one[0]), all[1].min(one[1]), all[2].min(one[2]), all[3].max(one[3]), all[4].max(one[4]), all[5].max(one[5])],
            ))),
            _ => return None,
        },
        ("IServerLevel", "alternate_current$getWireHandler")
        | ("ServerLevelMixin", "get.wireHandler") => level_field(&world(this)?)?,
        ("ServerLevelMixin", "set.wireHandler") => {
            let slot = Arc::as_ptr(&world(this)?) as usize;
            FIELDS.with(|fields| fields.borrow_mut().insert(slot, arguments[0]));
            0
        }
        ("LogManager" | "LoggerFactory" | "LogUtils", "getLogger") => {
            constant(Object::Logger, |known| matches!(known, Object::Logger))
        }
        ("Logger", "info" | "warn" | "error" | "debug" | "trace" | "fatal") => {
            // SLF4J's `{}` take the arguments in order: strings and integers as they read.
            let mut text = arguments
                .first()
                .and_then(|&word| read_string(word))
                .unwrap_or_default();
            for &word in arguments.get(1..).unwrap_or_default() {
                let value = read_string(word)
                    .or_else(|| read_integer(word).map(|value| value.to_string()))
                    .unwrap_or_else(|| "?".to_owned());
                text = text.replacen("{}", &value, 1);
            }
            match name {
                "info" => tracing::info!("{text}"),
                "warn" => tracing::warn!("{text}"),
                "debug" => tracing::debug!("{text}"),
                "trace" => tracing::trace!("{text}"),
                _ => tracing::error!("{text}"),
            }
            0
        }
        ("Logger", "isDebugEnabled" | "isTraceEnabled") => 0,
        ("Logger", "isInfoEnabled" | "isWarnEnabled" | "isErrorEnabled") => 1,
        ("LevelResource", "static.ROOT") => add(Object::LevelRoot),
        ("LevelResource", "static.PLAYER_DATA_DIR") => add(Object::LevelResource("playerdata")),
        ("MinecraftServer", "registryAccess" | "reloadableRegistries") => {
            let Object::Server(_) = this? else { return None };
            constant(Object::RegistryAccess, |known| {
                matches!(known, Object::RegistryAccess)
            })
        }
        ("MinecraftServer", "getPlayerList") => {
            let Object::Server(server) = this? else { return None };
            add(Object::PlayerList(server))
        }
        ("PlayerList", "getPlayers") => {
            let Object::PlayerList(server) = this? else { return None };
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for player in server.get_all_players() {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(
                    list,
                    add(Object::Player(player)),
                )?;
            }
            list
        }
        ("PlayerList", "getPlayer") if slot.descriptor.starts_with("(Ljava/util/UUID;)") => {
            let Object::PlayerList(server) = this? else { return None };
            let id = living::uuid_of(arguments[0])?;
            server.get_player_by_uuid(id).map_or(0, |player| add(Object::Player(player)))
        }
        ("PlayerList", "getPlayerByName") => {
            let Object::PlayerList(server) = this? else { return None };
            let asked = read_string(arguments[0])?;
            let player = server.get_all_players().into_iter().find(|player| player.gameprofile.name.eq_ignore_ascii_case(&asked));
            player.map_or(0, |player| add(Object::Player(player)))
        }
        ("PlayerList", "broadcastSystemMessage") if slot.descriptor.ends_with("Component;Z)V") => {
            let Object::PlayerList(server) = this? else { return None };
            let text = texts::read(arguments[0])?;
            for player in server.get_all_players() {
                player.send_system_message_raw(&text, arguments[1] != 0);
            }
            0
        }
        ("PlayerList", "getPlayerCount") => {
            let Object::PlayerList(server) = this? else { return None };
            server.get_all_players().len() as i64
        }
        ("PlayerList", "instanceof") => matches!(this, Some(Object::PlayerList(_))).into(),
        // `getWorldPath(resource)`: the overworld's folder resolved with the resource's name.
        ("MinecraftServer", "getWorldPath") => {
            let Object::Server(server) = this? else { return None };
            let world = server
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == "minecraft:overworld")?
                .clone();
            let root = world.level.level_folder.root_folder.clone();
            match argument(arguments[0])? {
                Object::LevelRoot => add(Object::Path(root.join("."))),
                Object::LevelResource(name) => add(Object::Path(root.join(name))),
                _ => return None,
            }
        }
        ("LevelStorageSource$LevelStorageAccess", "getLevelPath") => {
            match (this?, argument(arguments[0])?) {
                (Object::Storage(root), Object::LevelRoot) => add(Object::Path(root)),
                _ => return None,
            }
        }
        ("Path", "resolve") if slot.descriptor == "(Ljava/lang/String;)Ljava/nio/file/Path;" => {
            match this? {
                Object::Path(path) => {
                    add(Object::Path(inside_server(path.join(read_string(arguments[0])?))?))
                }
                _ => return None,
            }
        }
        ("Files", "exists") => match argument(arguments[0])? {
            Object::Path(path) => path.exists().into(),
            _ => return None,
        },
        ("Files", "isRegularFile") => match argument(arguments[0])? {
            Object::Path(path) => path.is_file().into(),
            _ => return None,
        },
        ("Files", "isDirectory") => match argument(arguments[0])? {
            Object::Path(path) => path.is_dir().into(),
            _ => return None,
        },
        // A server object's text, as `String.valueOf` gives it: a path's, as Java prints a
        // `Path`, and an identifier's `namespace:path`.
        ("Object", "toString") => match this? {
            Object::Path(path) | Object::Storage(path) => string(&path.to_string_lossy()),
            Object::Identifier(id) => string(&id),
            // As vanilla's `BlockPos` (a `Vec3i`) and `ChunkPos` print.
            Object::Pos(x, y, z) => string(&format!("BlockPos{{x={x}, y={y}, z={z}}}")),
            Object::ChunkPos(x, z) => string(&format!("[{x}, {z}]")),
            // As `Object.toString` prints any other: its class and a number.
            _ => string(&format!("net.minecraft.server.Object@{:x}", receiver.unwrap_or(0))),
        },
        ("ServerLevel", "getLevel") if matches!(this, Some(Object::World(_))) => {
            match this? {
                Object::World(world) => add(Object::World(world)),
                _ => return None,
            }
        }
        // `Paths.get` and `Path.of(first, more...)`, only inside the server's directory.
        ("Paths", "get") | ("Path", "of")
            if slot.descriptor == "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;" =>
        {
            let mut path = PathBuf::from(read_string(arguments[0])?);
            for part in pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[1])? {
                path.push(read_string(part)?);
            }
            add(Object::Path(inside_server(path)?))
        }
        ("File", "<init>") if slot.descriptor == "(Ljava/lang/String;)Ljava/io/File;" => {
            add(Object::Path(inside_server(PathBuf::from(read_string(arguments[0])?))?))
        }
        ("Path", "resolve") if slot.descriptor == "(Ljava/nio/file/Path;)Ljava/nio/file/Path;" => {
            match (this?, argument(arguments[0])?) {
                (Object::Path(path), Object::Path(other)) => {
                    add(Object::Path(inside_server(path.join(other))?))
                }
                _ => return None,
            }
        }
        ("Path", "toAbsolutePath") => match this? {
            Object::Path(path) => add(Object::Path(std::path::absolute(path).ok()?)),
            _ => return None,
        },
        // `normalize` drops `.` and folds `..`, as Java's does without the file system.
        ("Path", "normalize") => match this? {
            Object::Path(path) => {
                let mut out = PathBuf::new();
                for part in path.components() {
                    match part {
                        std::path::Component::CurDir => {}
                        std::path::Component::ParentDir if out.file_name().is_some() => {
                            out.pop();
                        }
                        other => out.push(other),
                    }
                }
                add(Object::Path(out))
            }
            _ => return None,
        },
        ("Path", "getFileName") => match this? {
            Object::Path(path) => path.file_name().map_or(0, |name| add(Object::Path(PathBuf::from(name)))),
            _ => return None,
        },
        ("Path", "toString") => match this? {
            Object::Path(path) => string(&path.to_string_lossy()),
            _ => return None,
        },
        ("Path", "instanceof") => matches!(this, Some(Object::Path(_))).into(),
        ("File", "getName") => match this? {
            Object::Path(path) => string(&path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()),
            _ => return None,
        },
        ("File", "isFile") => match this? {
            Object::Path(path) => path.is_file().into(),
            _ => return None,
        },
        ("File", "canRead" | "canWrite") => match this? {
            Object::Path(path) => path.exists().into(),
            _ => return None,
        },
        // `createNewFile`: true when it made the file, false when one was there.
        ("File", "createNewFile") => match this? {
            Object::Path(path) => std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .is_ok()
                .into(),
            _ => return None,
        },
        ("File", "renameTo") => match (this?, argument(arguments[0])?) {
            (Object::Path(from), Object::Path(to)) => std::fs::rename(from, to).is_ok().into(),
            _ => return None,
        },
        ("File", "static.separatorChar") => i64::from(b'/'),
        ("File", "static.separator") => string("/"),
        ("File" | "Path", "instanceof") => matches!(this, Some(Object::Path(_))).into(),
        ("StandardCharsets", field) if field.starts_with("static.") => {
            let name = match &field[7..] {
                "UTF_8" => "UTF-8",
                "US_ASCII" => "US-ASCII",
                "ISO_8859_1" => "ISO-8859-1",
                "UTF_16" => "UTF-16",
                "UTF_16BE" => "UTF-16BE",
                "UTF_16LE" => "UTF-16LE",
                _ => return None,
            };
            constant(Object::Charset(name), |known| matches!(known, Object::Charset(other) if *other == name))
        }
        ("Charset", "name" | "toString" | "displayName") => match this? {
            Object::Charset(name) => string(name),
            _ => return None,
        },
        ("Charset", "forName") => {
            let requested = read_string(arguments[0])?;
            let canonical = match requested.to_ascii_uppercase().as_str() {
                "UTF-8" | "UTF8" => "UTF-8",
                "US-ASCII" | "ASCII" => "US-ASCII",
                "ISO-8859-1" | "ISO8859_1" | "LATIN1" => "ISO-8859-1",
                "UTF-16" | "UTF16" => "UTF-16",
                "UTF-16BE" => "UTF-16BE",
                "UTF-16LE" => "UTF-16LE",
                _ => return None,
            };
            constant(Object::Charset(canonical), |known| {
                matches!(known, Object::Charset(other) if *other == canonical)
            })
        }
        ("Charset", "defaultCharset") => {
            constant(Object::Charset("UTF-8"), |known| {
                matches!(known, Object::Charset("UTF-8"))
            })
        }
        ("Charset", "instanceof") => matches!(this, Some(Object::Charset(_))).into(),
        ("File", "isDirectory") => match this? {
            Object::Path(path) => path.is_dir().into(),
            _ => return None,
        },
        // `readAllLines(path)`: UTF-8, its lines as `readLine` ends them, as the module's list.
        ("Files", "readAllLines") if slot.descriptor == "(Ljava/nio/file/Path;)Ljava/util/List;" => {
            match argument(arguments[0])? {
                Object::Path(path) => {
                    let text = std::fs::read_to_string(inside_server(path)?).ok()?;
                    let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
                    for line in java_lines(&text) {
                        pumpkin_hybrid_compat::aot::general_runtime::list_push(list, string(&line))?;
                    }
                    list
                }
                _ => return None,
            }
        }
        ("Files", "readString") if slot.descriptor == "(Ljava/nio/file/Path;)Ljava/lang/String;" => {
            match argument(arguments[0])? {
                Object::Path(path) => string(&std::fs::read_to_string(path).ok()?),
                _ => return None,
            }
        }
        // A `BufferedReader` or `BufferedWriter` over another is that one.
        ("BufferedWriter" | "BufferedReader", "<init>") => {
            match argument(arguments[0])? {
                object @ (Object::Writer(_) | Object::Reader(_) | Object::Chars(_)) => add(object),
                _ => return None,
            }
        }
        ("EnvType", "static.CLIENT") => {
            constant(Object::EnvType(true), |known| matches!(known, Object::EnvType(true)))
        }
        ("EnvType", "static.SERVER") => {
            constant(Object::EnvType(false), |known| matches!(known, Object::EnvType(false)))
        }
        // The enum's own, as a `when` over it asks (`EnvType.values()`, then `ordinal()`):
        // `CLIENT`, then `SERVER`.
        ("EnvType", "values") => object_array(&[
            constant(Object::EnvType(true), |known| matches!(known, Object::EnvType(true))),
            constant(Object::EnvType(false), |known| matches!(known, Object::EnvType(false))),
        ]),
        ("EnvType", "ordinal") => match this? {
            Object::EnvType(client) => i64::from(!client),
            _ => return None,
        },
        ("EnvType", "name") => match this? {
            Object::EnvType(client) => string(if client { "CLIENT" } else { "SERVER" }),
            _ => return None,
        },
        ("EnvType", "instanceof") => matches!(this, Some(Object::EnvType(_))).into(),
        // The frontend's `java.io` streams read and write whole files, one char per byte.
        ("HostFiles", "read") => match argument(arguments[0])? {
            Object::Path(path) => match std::fs::read(inside_server(path)?) {
                Ok(bytes) => string(&bytes.iter().map(|&byte| char::from(byte)).collect::<String>()),
                Err(_) => 0,
            },
            _ => return None,
        },
        // A directory's entries whose names match a glob of literals and `*`, as the file
        // system lists them (`DirectoryListing`).
        // `NonNullList.withSize(size, value)` and `create()` as the module's list, which its
        // `List` calls read. Its own calls are the companion's.
        ("NonNullList", "withSize") => {
            pumpkin_hybrid_compat::aot::general_runtime::filled_list((arguments[0] as i32).max(0) as usize, arguments[1])?
        }
        ("NonNullList", "create") => pumpkin_hybrid_compat::aot::general_runtime::array_list()?,
        // The server's clock.
        ("HostClock", "currentTimeMillis") => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
            i64::try_from(now.as_millis()).ok()?
        }
        ("HostClock", "nanoTime") => {
            static START: OnceLock<std::time::Instant> = OnceLock::new();
            i64::try_from(START.get_or_init(std::time::Instant::now).elapsed().as_nanos()).ok()?
        }
        // The halves of an entity's UUID, which the library's `UUID` is made of.
        ("HostEntities", "uuidMost" | "uuidLeast") => {
            let (most, least) = uuid_of(&argument(arguments[0])?)?.as_u64_pair();
            (if name == "uuidMost" { most } else { least }) as i64
        }
        ("HostEntities", "hosted") => matches!(argument(arguments[0]), Some(Object::Player(_) | Object::Entity(_))).into(),
        // `File.listFiles()`: in the order the directory lists them.
        ("HostFiles", "files") => match argument(arguments[0])? {
            Object::Path(directory) => match std::fs::read_dir(inside_server(directory)?) {
                Ok(entries) => {
                    let files: Vec<i64> = entries
                        .filter_map(|entry| Some(add(Object::Path(entry.ok()?.path()))))
                        .collect();
                    pumpkin_hybrid_compat::aot::general_runtime::object_array(&files)
                }
                Err(_) => 0,
            },
            _ => return None,
        },
        ("HostFiles", "list") => match argument(arguments[0])? {
            Object::Path(directory) => {
                let glob = read_string(arguments[1])?;
                if glob.contains(['?', '[', ']', '{', '}', '\\', '/']) {
                    return None;
                }
                let Ok(entries) = std::fs::read_dir(inside_server(directory.clone())?) else {
                    return Some(0);
                };
                let mut paths = Vec::new();
                for entry in entries {
                    let name = entry.ok()?.file_name().into_string().ok()?;
                    if glob_matches(&glob, &name) {
                        paths.push(add(Object::Path(directory.join(name))));
                    }
                }
                object_array(&paths)
            }
            _ => return None,
        },
        ("HostFiles", "write") => match argument(arguments[0])? {
            Object::Path(path) => {
                let bytes: Option<Vec<u8>> = read_string(arguments[1])?
                    .chars()
                    .map(|c| u8::try_from(u32::from(c)).ok())
                    .collect();
                i64::from(std::fs::write(inside_server(path)?, bytes?).is_ok())
            }
            _ => return None,
        },
        ("Files", "newBufferedReader") => match argument(arguments[0])? {
            Object::Path(path) => {
                let text = std::fs::read_to_string(path).ok()?;
                let lines = text.lines().map(str::to_owned).collect();
                add(Object::Reader(Rc::new(RefCell::new(lines))))
            }
            _ => return None,
        },
        ("BufferedReader", "readLine") => match this? {
            Object::Reader(lines) => lines
                .borrow_mut()
                .pop_front()
                .map_or(0, |line| string(&line)),
            _ => return None,
        },
        (
            "BufferedReader" | "BufferedWriter" | "FileReader" | "FileWriter" | "PrintWriter"
            | "Reader" | "Writer",
            "close",
        ) => {
            if let Some(Object::Writer(writer)) = this {
                let (path, text) = &*writer.borrow();
                std::fs::write(path, text).ok()?;
            }
            0
        }
        // `PrintWriter(file)` or `(fileName)`, with or without a charset: UTF-8 here.
        ("PrintWriter", "<init>") => match argument(arguments[0]).or_else(|| {
            read_string(arguments[0])
                .and_then(|name| inside_server(PathBuf::from(name)))
                .map(Object::Path)
        })? {
            Object::Path(path) => {
                std::fs::write(&path, "").ok()?;
                add(Object::Writer(Rc::new(RefCell::new((path, String::new())))))
            }
            _ => return None,
        },
        // `print(text)` writes `"null"` for null, as Java's; `println` ends the line.
        ("PrintWriter", "write" | "print" | "println") if slot.descriptor == "(Ljava/lang/String;)V" => match this? {
            Object::Writer(writer) => {
                let text = if arguments[0] == 0 && name != "write" {
                    "null".to_owned()
                } else {
                    read_string(arguments[0])?
                };
                let mut writer = writer.borrow_mut();
                writer.1.push_str(&text);
                if name == "println" {
                    writer.1.push('\n');
                }
                0
            }
            _ => return None,
        },
        // `Scanner(File)` reads UTF-8 and ends its lines as `nextLine` does.
        ("Scanner", "<init>") => match argument(arguments[0])? {
            Object::Path(path) => {
                let text = std::fs::read_to_string(path).ok()?;
                add(Object::Reader(Rc::new(RefCell::new(java_lines(&text)))))
            }
            _ => return None,
        },
        ("Scanner", "hasNextLine") => match this? {
            Object::Reader(lines) => i64::from(!lines.borrow().is_empty()),
            _ => return None,
        },
        ("Scanner", "nextLine") => match this? {
            Object::Reader(lines) => string(&lines.borrow_mut().pop_front()?),
            _ => return None,
        },
        ("Path", "getParent") => match this? {
            Object::Path(path) => path
                .parent()
                .map_or(0, |parent| add(Object::Path(parent.to_owned()))),
            _ => return None,
        },
        ("Files", "createDirectories") => match argument(arguments[0])? {
            Object::Path(path) => {
                std::fs::create_dir_all(&path).ok()?;
                arguments[0]
            }
            _ => return None,
        },
        ("File", "getParentFile") => match this? {
            Object::Path(path) => path
                .parent()
                .map_or(0, |parent| add(Object::Path(parent.to_owned()))),
            _ => return None,
        },
        ("File", "mkdirs") => match this? {
            Object::Path(path) => {
                let made = !path.exists() && std::fs::create_dir_all(&path).is_ok();
                i64::from(made)
            }
            _ => return None,
        },
        ("File", "toPath") => match this? {
            Object::Path(path) => add(Object::Path(path)),
            _ => return None,
        },
        ("File", "delete") => match this? {
            Object::Path(path) => i64::from(std::fs::remove_file(path).is_ok()),
            _ => return None,
        },
        // A file that exists already is the JDK's `FileAlreadyExistsException`, unserved here.
        ("Files", "createFile") => match argument(arguments[0])? {
            Object::Path(path) => {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .ok()?;
                arguments[0]
            }
            _ => return None,
        },
        ("Files", "writeString") => match argument(arguments[0])? {
            Object::Path(path) => {
                let text = read_string(arguments[1])?;
                let append = read_array(arguments[2])
                    .unwrap_or_default()
                    .into_iter()
                    .any(|word| matches!(argument(word), Some(Object::Append)));
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(append)
                    .truncate(!append)
                    .open(&path)
                    .ok()?;
                std::io::Write::write_all(&mut file, text.as_bytes()).ok()?;
                arguments[0]
            }
            _ => return None,
        },
        ("StandardOpenOption", "static.APPEND") => {
            constant(Object::Append, |known| matches!(known, Object::Append))
        }
        // What `newBufferedWriter` does anyway: it writes the whole file when closed.
        ("StandardOpenOption", "static.CREATE" | "static.TRUNCATE_EXISTING" | "static.WRITE") => {
            constant(Object::Inert, |known| matches!(known, Object::Inert))
        }
        ("System", "static.out") => {
            constant(Object::StdOut, |known| matches!(known, Object::StdOut))
        }
        ("PrintStream", "println") if slot.descriptor == "(Ljava/lang/String;)V" => match this? {
            Object::StdOut => {
                println!("{}", read_string(arguments[0])?);
                0
            }
            _ => return None,
        },
        ("FabricLoader", "isModLoaded") => {
            i64::from(loaded_mods().contains(read_string(arguments[0])?.as_str()))
        }
        ("FabricLoader", "getModContainer") => {
            let id = read_string(arguments[0])?;
            if loaded_mods().contains(id.as_str()) {
                add(Object::NeoContainer(id))
            } else {
                0
            }
        }
        ("ModContainer", "instanceof") => {
            i64::from(matches!(this, Some(Object::NeoContainer(_))))
        }
        // A server the profile starts is never Fabric's development environment.
        ("FabricLoader", "isDevelopmentEnvironment") => 0,
        ("FabricLoader", "getConfigDir") => {
            let folder = std::env::current_dir().ok()?.join("config");
            std::fs::create_dir_all(&folder).ok()?;
            add(Object::Path(folder))
        }
        // The server's own directory, where Fabric's game directory is.
        ("FabricLoader", "getGameDir") => add(Object::Path(std::env::current_dir().ok()?)),
        ("Path", "toFile") => match this? {
            Object::Path(path) => add(Object::Path(path)),
            _ => return None,
        },
        ("File", "<init>")
            if slot.descriptor == "(Ljava/io/File;Ljava/lang/String;)Ljava/io/File;" =>
        {
            match argument(arguments[0])? {
                Object::Path(path) => add(Object::Path(path.join(read_string(arguments[1])?))),
                _ => return None,
            }
        }
        ("File", "getAbsolutePath") => match this? {
            Object::Path(path) => string(&std::path::absolute(path).ok()?.to_string_lossy()),
            _ => return None,
        },
        ("File", "exists") => match this? {
            Object::Path(path) => path.exists().into(),
            _ => return None,
        },
        // `FileReader` decodes UTF-8, the JDK's default charset.
        ("FileReader", "<init>") => match argument(arguments[0])? {
            Object::Path(path) => {
                let units = std::fs::read_to_string(path).ok()?.encode_utf16().collect();
                add(Object::Chars(Rc::new(RefCell::new((units, 0)))))
            }
            _ => return None,
        },
        // A `newBufferedReader` gives its lines back with the line ends `lines` took.
        ("Reader" | "BufferedReader", "read")
            if slot.descriptor == "()I" && matches!(this, Some(Object::Reader(_))) =>
        {
            let Some(Object::Reader(lines)) = this else {
                return None;
            };
            let mut lines = lines.borrow_mut();
            match lines.front_mut() {
                None => -1,
                Some(line) if line.is_empty() => {
                    lines.pop_front();
                    i64::from(b'\n')
                }
                Some(line) => {
                    let first = line.chars().next()?;
                    line.drain(..first.len_utf8());
                    i64::from(u32::from(first))
                }
            }
        }
        ("Reader" | "FileReader", "read") if slot.descriptor == "()I" => match this? {
            Object::Chars(chars) => {
                let mut chars = chars.borrow_mut();
                let (units, next) = &mut *chars;
                match units.get(*next) {
                    Some(&unit) => {
                        *next += 1;
                        i64::from(unit)
                    }
                    None => -1,
                }
            }
            _ => return None,
        },
        // `FileWriter` makes the file empty when it opens it.
        ("FileWriter", "<init>") => match argument(arguments[0])? {
            Object::Path(path) => {
                std::fs::write(&path, "").ok()?;
                add(Object::Writer(Rc::new(RefCell::new((path, String::new())))))
            }
            _ => return None,
        },
        ("Writer" | "FileWriter", "instanceof") => matches!(this, Some(Object::Writer(_))).into(),
        // A `FileReader` is a `Reader` (Gson's `fromJson(reader, …)` takes one).
        ("Reader" | "FileReader", "instanceof") => matches!(this, Some(Object::Chars(_))).into(),
        ("Writer" | "FileWriter", "write") if slot.descriptor == "(Ljava/lang/String;)V" => {
            match this? {
                Object::Writer(writer) => {
                    writer.borrow_mut().1.push_str(&read_string(arguments[0])?);
                    0
                }
                _ => return None,
            }
        }
        ("Files", "newBufferedWriter") => match argument(arguments[0])? {
            Object::Path(path) => add(Object::Writer(Rc::new(RefCell::new((path, String::new()))))),
            _ => return None,
        },
        ("BufferedWriter", "write" | "newLine") => match this? {
            Object::Writer(writer) => {
                let text = &mut writer.borrow_mut().1;
                match slot.descriptor.as_str() {
                    "(Ljava/lang/String;)V" => text.push_str(&read_string(arguments[0])?),
                    "(I)V" => text.push(char::from_u32(arguments[0] as u32)?),
                    _ => text.push('\n'),
                }
                0
            }
            _ => return None,
        },
        ("ServerLevel" | "Level", "dimension") => key(world(this)?.dimension.minecraft_name),
        ("Level", "static.OVERWORLD") => key("minecraft:overworld"),
        ("Level", "static.NETHER") => key("minecraft:the_nether"),
        ("Level", "static.END") => key("minecraft:the_end"),
        ("ServerLevel" | "Level", "getServer") => {
            add(Object::Server(world(this)?.server.upgrade()?))
        }
        ("MinecraftServer", "overworld") => match this? {
            Object::Server(server) => server
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == "minecraft:overworld")
                .map_or(0, |world| add(Object::World(world.clone()))),
            _ => return None,
        },
        // The generation region a code mod's feature is placed in (`WorldGenRegion`).
        (
            "WorldGenLevel" | "ServerLevelAccessor" | "LevelAccessor" | "LevelReader" | "BlockGetter"
            | "LevelWriter" | "LevelHeightAccessor" | "CommonLevelAccessor" | "WorldGenRegion" | "LevelSimulatedReader",
            _,
        ) if matches!(this, Some(Object::GenLevel(_))) => {
            let Some(Object::GenLevel(region)) = this else { return None };
            // SAFETY: the region is lent for the placement that made the object, which runs now.
            let region = unsafe { &mut *region };
            match name {
                "getLevel" => {
                    let world = region.level()?.downcast_ref::<Arc<World>>()?.clone();
                    add(Object::World(world))
                }
                "getBlockState" => match argument(arguments[0])? {
                    Object::Pos(x, y, z) => {
                        state(region.block_state(&Vector3::new(x, y, z)).as_raw())
                    }
                    _ => return None,
                },
                // Vanilla's `WorldGenRegion` random: the level's `worldgen_region_random`
                // factory at the center chunk, one per region, as the region's features share it.
                "getRandom" => {
                    let seed = region.level()?.downcast_ref::<Arc<World>>()?.level.seed.0;
                    add(Object::Random(region_random(region as *const _ as *const () as usize, region.center_chunk(), seed)))
                }
                "isOutsideBuildHeight" => {
                    let y = match argument(arguments[0]) {
                        Some(Object::Pos(_, y, _)) => y,
                        _ if slot.descriptor == "(I)Z" => arguments[0] as i32,
                        _ => return None,
                    };
                    let (min, top) = region.y_range();
                    (y < min || y >= top).into()
                }
                // What the region has of its level: the seed, sea level and dimension.
                "getSeed" => region.level()?.downcast_ref::<Arc<World>>()?.level.seed.0 as i64,
                "getSeaLevel" => i64::from(region.level()?.downcast_ref::<Arc<World>>()?.sea_level),
                "dimensionType" => add(Object::LevelDimension(region.level()?.downcast_ref::<Arc<World>>()?.clone())),
                "scheduleTick" if slot.descriptor.contains("block/Block;I)") => {
                    let (Some(pos), Some(Object::Block(block))) = (position(argument(arguments[0])), argument(arguments[1])) else {
                        return None;
                    };
                    region.schedule_block_tick(pos, block, u8::try_from(arguments[2].max(0)).unwrap_or(u8::MAX));
                    0
                }
                "scheduleTick" if slot.descriptor.contains("material/Fluid;I)") => {
                    let (Some(pos), Some(Object::Fluid(fluid))) = (position(argument(arguments[0])), argument(arguments[1])) else {
                        return None;
                    };
                    // shortcut: the region schedules a fluid at its own delay; upgrade when a
                    // mod's fluid tick delay must be kept in generation.
                    region.schedule_fluid_tick(pos, fluid);
                    0
                }
                "getBlockEntity" => match argument(arguments[0])? {
                    Object::Pos(x, y, z) => block_entity(region.block_state(&Vector3::new(x, y, z))),
                    _ => return None,
                },
                "isEmptyBlock" => match argument(arguments[0])? {
                    Object::Pos(x, y, z) => region.block_state(&Vector3::new(x, y, z)).to_state().is_air().into(),
                    _ => return None,
                },
                "getFluidState" => match argument(arguments[0])? {
                    Object::Pos(x, y, z) => add(Object::FluidState(fluid_of(region.block_state(&Vector3::new(x, y, z))))),
                    _ => return None,
                },
                // `setBlock(pos, state, flags)`: placed as worldgen places, no updates.
                "setBlock" => match (argument(arguments[0])?, argument(arguments[1])?) {
                    (Object::Pos(x, y, z), Object::State(id)) => {
                        region.set_block_state(&Vector3::new(x, y, z), BlockStateId::from_raw(id)?.to_state());
                        CODE_FEATURE_BLOCKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        1
                    }
                    _ => return None,
                },
                "getMinY" => i64::from(region.y_range().0),
                "getMaxY" => i64::from(region.y_range().1 - 1),
                "getHeight" if arguments.is_empty() => {
                    let (min, top) = region.y_range();
                    i64::from(top - min)
                }
                "getHeight" => {
                    let Some(Object::HeightmapType(kind)) = argument(arguments[0]) else {
                        return None;
                    };
                    let heightmap = match kind {
                        "WORLD_SURFACE_WG" => pumpkin_util::HeightMap::WorldSurfaceWg,
                        "WORLD_SURFACE" => pumpkin_util::HeightMap::WorldSurface,
                        "OCEAN_FLOOR_WG" => pumpkin_util::HeightMap::OceanFloorWg,
                        "OCEAN_FLOOR" => pumpkin_util::HeightMap::OceanFloor,
                        "MOTION_BLOCKING" => pumpkin_util::HeightMap::MotionBlocking,
                        _ => pumpkin_util::HeightMap::MotionBlockingNoLeaves,
                    };
                    i64::from(region.top_y(&heightmap, arguments[1] as i32, arguments[2] as i32))
                }
                "isClientSide" => 0,
                "instanceof" => 1,
                _ => return None,
            }
        }
        // A chunk's position, as `ChunkPos` keeps it: its coordinates as fields and methods.
        ("ChunkPos", "containing") => match argument(arguments[0])? {
            Object::Pos(x, _, z) => add(Object::ChunkPos(x >> 4, z >> 4)),
            _ => return None,
        },
        ("ChunkPos", "<init>") if slot.descriptor == "(II)V" || slot.descriptor.starts_with("(II)") => {
            add(Object::ChunkPos(arguments[0] as i32, arguments[1] as i32))
        }
        ("ChunkPos", "get.x" | "x") => match this? {
            Object::ChunkPos(x, _) => i64::from(x),
            _ => return None,
        },
        ("ChunkPos", "get.z" | "z") => match this? {
            Object::ChunkPos(_, z) => i64::from(z),
            _ => return None,
        },
        ("ChunkPos", "getMinBlockX") => match this? {
            Object::ChunkPos(x, _) => i64::from(x << 4),
            _ => return None,
        },
        ("ChunkPos", "getMinBlockZ") => match this? {
            Object::ChunkPos(_, z) => i64::from(z << 4),
            _ => return None,
        },
        ("ChunkPos", "getMaxBlockX") => match this? {
            Object::ChunkPos(x, _) => i64::from((x << 4) + 15),
            _ => return None,
        },
        ("ChunkPos", "getMaxBlockZ") => match this? {
            Object::ChunkPos(_, z) => i64::from((z << 4) + 15),
            _ => return None,
        },
        ("ChunkPos", "getMiddleBlockPosition") => match this? {
            Object::ChunkPos(x, z) => add(Object::Pos(x * 16 + 8, arguments[0] as i32, z * 16 + 8)),
            _ => return None,
        },
        ("ChunkPos", "toLong") => match this? {
            Object::ChunkPos(x, z) => i64::from(x as u32) | (i64::from(z as u32) << 32),
            _ => return None,
        },
        ("ChunkPos", "equals") => match (this?, argument(arguments[0])) {
            (Object::ChunkPos(x, z), Some(Object::ChunkPos(a, b))) => (x == a && z == b).into(),
            (Object::ChunkPos(..), _) => 0,
            _ => return None,
        },
        ("ChunkPos", "instanceof") => matches!(this, Some(Object::ChunkPos(..))).into(),
        ("BlockPos", "getX" | "getY" | "getZ") => {
            let pos = position(this)?;
            i64::from(match name {
                "getX" => pos.0.x,
                "getY" => pos.0.y,
                _ => pos.0.z,
            })
        }
        ("BlockPos", "immutable") => receiver.map_or(0, |handle| wrap(handle)),
        // The same text when it changes nothing, as vanilla's.
        ("SignText", "instanceof") => i64::from(matches!(this, Some(Object::SignText(_)))),
        ("SignText", "setHasGlowingText") => match this? {
            Object::SignText(glows) if glows == (arguments[0] & 1 != 0) => wrap(receiver?),
            Object::SignText(glows) => add(Object::SignText(!glows)),
            _ => return None,
        },
        // `betweenClosedStream(a, b)`: every position of the box, x fastest, then y, then z, as
        // vanilla's cursor goes; the frontend makes the stream of the array.
        ("BlockPos", "betweenClosedStream") => {
            let (Object::Pos(ax, ay, az), Object::Pos(bx, by, bz)) =
                (argument(arguments[0])?, argument(arguments[1])?)
            else {
                return None;
            };
            let (min, max) = ((ax.min(bx), ay.min(by), az.min(bz)), (ax.max(bx), ay.max(by), az.max(bz)));
            let mut positions = Vec::new();
            for z in min.2..=max.2 {
                for y in min.1..=max.1 {
                    for x in min.0..=max.0 {
                        positions.push(add(Object::Pos(x, y, z)));
                    }
                }
            }
            object_array(&positions)
        }
        ("BlockPos", "relative") if arguments.len() == 1 => match argument(arguments[0])? {
            Object::Direction(direction) => {
                let pos = position(this)?.offset(direction.to_offset());
                add(Object::Pos(pos.0.x, pos.0.y, pos.0.z))
            }
            _ => return None,
        },
        // Vanilla's offsets of a position, by a count when given one; `MutableBlockPos` is
        // the host's immutable one, so each gives a new position.
        ("BlockPos" | "Vec3i", "above" | "below" | "north" | "south" | "east" | "west") => {
            let pos = position(this)?;
            let count = if slot.descriptor.starts_with("(I)") { arguments[0] as i32 } else { 1 };
            let (dx, dy, dz) = match name {
                "above" => (0, 1, 0),
                "below" => (0, -1, 0),
                "north" => (0, 0, -1),
                "south" => (0, 0, 1),
                "east" => (1, 0, 0),
                _ => (-1, 0, 0),
            };
            add(Object::Pos(
                pos.0.x.wrapping_add(dx * count),
                pos.0.y.wrapping_add(dy * count),
                pos.0.z.wrapping_add(dz * count),
            ))
        }
        ("BlockPos", "relative") if slot.descriptor.starts_with("(Lnet/minecraft/core/Direction;I)") => {
            let (Some(pos), Some(Object::Direction(direction))) = (position(this), argument(arguments[0])) else {
                return None;
            };
            let step = direction.to_offset();
            let count = arguments[1] as i32;
            add(Object::Pos(
                pos.0.x.wrapping_add(step.x * count),
                pos.0.y.wrapping_add(step.y * count),
                pos.0.z.wrapping_add(step.z * count),
            ))
        }
        ("BlockPos" | "Vec3i", "atY") => {
            let pos = position(this)?;
            add(Object::Pos(pos.0.x, arguments[0] as i32, pos.0.z))
        }
        ("BlockPos" | "Vec3i", "offset") if slot.descriptor.starts_with("(III)") => {
            let pos = position(this)?;
            add(Object::Pos(
                pos.0.x.wrapping_add(arguments[0] as i32),
                pos.0.y.wrapping_add(arguments[1] as i32),
                pos.0.z.wrapping_add(arguments[2] as i32),
            ))
        }
        ("BlockPos" | "Vec3i", "offset" | "subtract") if slot.descriptor.starts_with("(Lnet/minecraft/core/Vec3i;)") => {
            let (pos, other) = (position(this)?, position(argument(arguments[0]))?);
            let sign = if name == "offset" { 1 } else { -1 };
            add(Object::Pos(
                pos.0.x.wrapping_add(sign * other.0.x),
                pos.0.y.wrapping_add(sign * other.0.y),
                pos.0.z.wrapping_add(sign * other.0.z),
            ))
        }
        ("BlockPos" | "Vec3i", "distManhattan") => {
            let (pos, other) = (position(this)?, position(argument(arguments[0]))?);
            i64::from(
                (pos.0.x - other.0.x).abs() + (pos.0.y - other.0.y).abs() + (pos.0.z - other.0.z).abs(),
            )
        }
        // `Vec3i.distSqr`: in doubles, as vanilla.
        ("BlockPos" | "Vec3i", "distSqr") => {
            let (pos, other) = (position(this)?, position(argument(arguments[0]))?);
            let d = |a: i32, b: i32| f64::from(a) - f64::from(b);
            let (x, y, z) = (d(pos.0.x, other.0.x), d(pos.0.y, other.0.y), d(pos.0.z, other.0.z));
            (x * x + y * y + z * z).to_bits() as i64
        }
        ("BlockPos", "equals") => {
            let pos = position(this)?;
            (position(argument(arguments[0])) == Some(pos)).into()
        }
        // `Vec3i.hashCode`.
        ("BlockPos", "hashCode") => {
            let pos = position(this)?;
            i64::from(
                pos.0
                    .y
                    .wrapping_add(pos.0.z.wrapping_mul(31))
                    .wrapping_mul(31)
                    .wrapping_add(pos.0.x),
            )
        }
        // `BlockPos.of(long)`, `asLong`'s inverse, each field sign-extended.
        ("BlockPos", "of") if slot.descriptor == "(J)Lnet/minecraft/core/BlockPos;" => {
            let packed = arguments[0];
            add(Object::Pos(
                (packed >> 38) as i32,
                ((packed << 52) >> 52) as i32,
                ((packed << 26) >> 38) as i32,
            ))
        }
        // `BlockPos.asLong`: 26 bits of x, 26 of z and 12 of y.
        ("BlockPos", "asLong") => {
            let pos = position(this)?;
            let mask = |bits: u32| (1_i64 << bits) - 1;
            ((i64::from(pos.0.x) & mask(26)) << 38)
                | (i64::from(pos.0.y) & mask(12))
                | ((i64::from(pos.0.z) & mask(26)) << 12)
        }
        ("ServerLevel" | "Level" | "LevelHeightAccessor", "getMinY") if matches!(this, Some(Object::World(_))) => i64::from(world(this)?.dimension.min_y),
        ("ServerLevel" | "Level" | "LevelHeightAccessor", "getMaxY") if matches!(this, Some(Object::World(_))) => {
            let world = world(this)?;
            i64::from(world.dimension.min_y + world.dimension.height - 1)
        }
        ("ServerLevel" | "Level" | "LevelHeightAccessor", "getSectionIndex") if matches!(this, Some(Object::World(_))) => {
            let world = world(this)?;
            i64::from((arguments[0] as i32 >> 4) - (world.dimension.min_y >> 4))
        }
        ("ChunkStatus", "static.FULL") => add(Object::ChunkStatusFull),
        // The chunk of a wire being updated is loaded, as vanilla's `getChunk(…, FULL, true)`
        // requires.
        ("ServerLevel" | "Level", "getChunk") => match arguments {
            [x, z, ..] => add(Object::Chunk(world(this)?, *x as i32, *z as i32)),
            // `getChunk(BlockPos)`: the chunk that holds the position.
            [pos] => match argument(*pos)? {
                Object::Pos(x, _, z) => add(Object::Chunk(world(this)?, x >> 4, z >> 4)),
                _ => return None,
            },
            [] => return None,
        },
        ("ChunkAccess" | "LevelChunk", "getSections") => match this? {
            Object::Chunk(world, x, z) => {
                let count = world.dimension.height / 16;
                let sections: Vec<i64> = (0..count)
                    .map(|index| add(Object::Section(world.clone(), x, z, index)))
                    .collect();
                object_array(&sections)
            }
            _ => return None,
        },
        ("LevelChunkSection", "setBlockState") => match (this?, state_id(argument(arguments[3]))) {
            (Object::Section(world, x, z, index), Some(new)) => {
                let pos = BlockPos(Vector3::new(
                    x * 16 + arguments[0] as i32,
                    (world.dimension.min_y >> 4) * 16 + index * 16 + arguments[1] as i32,
                    z * 16 + arguments[2] as i32,
                ));
                state(world.set_block_state_in_section(&pos, new).as_raw())
            }
            _ => return None,
        },
        ("ChunkAccess" | "LevelChunk", "markUnsaved") => 0,
        // The chunk source is the level itself (`level::serve`).
        ("ServerChunkCache", "blockChanged") => {
            world(this)?.block_changed(&position(argument(arguments[0]))?);
            0
        }
        // `BlockState.updateIndirectNeighbourShapes`: the block's `prepare`.
        ("BlockState", "updateIndirectNeighbourShapes") => {
            let id = state_id(this)?;
            let world = world(argument(arguments[0]))?;
            let pos = position(argument(arguments[1]))?;
            let block = Block::from_state_id(id);
            world
                .block_registry
                .prepare(&world, &pos, block, id, flags(arguments[2]));
            0
        }
        // `BlockState.updateNeighbourShapes`: each neighbour's shape follows the block.
        ("BlockState", "updateNeighbourShapes") => {
            let world = world(argument(arguments[0]))?;
            let pos = position(argument(arguments[1]))?;
            world
                .block_registry
                .update_neighbors(&world, &pos, flags(arguments[2]));
            0
        }
        ("Block", "defaultBlockState") => match this? {
            Object::Block(found) => state(found.default_state.id.as_raw()),
            _ => return None,
        },
        ("BlockState", "is") => match argument(arguments[0])? {
            Object::Block(found) => (Block::from_state_id(state_id(this)?).id == found.id).into(),
            of @ Object::ModBlock(_) => deferred::block_of(&of).is_some_and(|of| Block::from_state_id(state_id(this).unwrap_or_default()).id == of.id).into(),
            _ => return None,
        },
        ("BlockState", "getBlockHolder") => {
            add(Object::BlockHolder(Block::from_state_id(state_id(this)?)))
        }
        ("BlockState", "getBlock") => block(Block::from_state_id(state_id(this)?)),
        // The state's flags as vanilla's `BlockStateBase` keeps them.
        ("BlockState" | "BlockBehaviour$BlockStateBase", "canBeReplaced") if slot.descriptor == "()Z" => {
            state_id(this)?.to_state().replaceable().into()
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "canOcclude") => state_id(this)?.to_state().can_occlude().into(),
        ("BlockState" | "BlockBehaviour$BlockStateBase", "isSolidRender") => {
            state_id(this)?.to_state().is_solid_render().into()
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "isSolid") => state_id(this)?.to_state().is_solid().into(),
        // `BlockState.tick` and `randomTick(level, pos, random)`: the block's own, as the level
        // runs them for the block at `pos`.
        ("BlockState" | "BlockBehaviour$BlockStateBase", "tick" | "randomTick") => {
            let block = Block::from_state_id(state_id(this)?);
            let world = world(argument(arguments[0]))?;
            let pos = position(argument(arguments[1]))?;
            if let Some(behaviour) = world.block_registry.get_pumpkin_block(block.id) {
                if name == "tick" {
                    behaviour.on_scheduled_tick(pumpkin_core::block::OnScheduledTickArgs {
                        world: &world,
                        block,
                        position: &pos,
                    });
                } else {
                    behaviour.random_tick(pumpkin_core::block::RandomTickArgs {
                        world: &world,
                        block,
                        position: &pos,
                    });
                }
            }
            0
        }
        ("RandomSource", "instanceof") => matches!(
            this,
            Some(Object::Random(_) | Object::LevelRandom | Object::OwnedRandom(_))
        )
        .into(),
        ("BlockState" | "BlockBehaviour$BlockStateBase", "isRandomlyTicking") => {
            state_id(this)?.to_state().has_random_ticks().into()
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "isFaceSturdy") => match argument(arguments[2])? {
            Object::Direction(side) => state_id(this)?.to_state().is_side_solid(side).into(),
            _ => return None,
        },
        // `Block.isFaceFull` of the collision shape; an entity stands on the top one.
        // shortcut: one box has to cover the face, which no top or bottom of vanilla's needs more for.
        ("BlockState" | "BlockBehaviour$BlockStateBase", "entityCanStandOn" | "entityCanStandOnFace") => {
            let up = match (name, arguments.get(3).and_then(|&side| argument(side))) {
                ("entityCanStandOn", _) | (_, Some(Object::Direction(BlockDirection::Up))) => true,
                (_, Some(Object::Direction(BlockDirection::Down))) => false,
                _ => return None,
            };
            state_id(this)?
                .to_state()
                .get_block_collision_shapes()
                .any(|shape| {
                    let (min, max) = (shape.min, shape.max);
                    min.x <= 0.0 && min.z <= 0.0 && max.x >= 1.0 && max.z >= 1.0 && if up { max.y >= 1.0 } else { min.y <= 0.0 }
                })
                .into()
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase", "isCollisionShapeFullBlock") => {
            state_id(this)?.to_state().is_full_cube().into()
        }
        // Pumpkin's conductor test, the one its own wire uses.
        ("BlockState", "isRedstoneConductor") => state_id(this)?.to_state().is_solid_block().into(),
        // shortcut: Pumpkin asks a block whether it emits power from a side; vanilla's
        // `isSignalSource` has none, so this asks for the side below.
        ("BlockState", "isSignalSource") => {
            let id = state_id(this)?;
            any_world()?
                .block_registry
                .emits_redstone_power(
                    Block::from_state_id(id),
                    id.to_state(),
                    BlockDirection::Down,
                )
                .into()
        }
        ("BlockState", "getSignal" | "getDirectSignal") => {
            let id = state_id(this)?;
            let world = world(argument(arguments[0]))?;
            let pos = position(argument(arguments[1]))?;
            let Object::Direction(side) = argument(arguments[2])? else {
                return None;
            };
            let block = Block::from_state_id(id);
            i64::from(if name == "getSignal" {
                world.block_registry.get_weak_redstone_power(
                    block,
                    &world,
                    &pos,
                    id.to_state(),
                    side,
                )
            } else {
                world.block_registry.get_strong_redstone_power(
                    block,
                    &world,
                    &pos,
                    id.to_state(),
                    side,
                )
            })
        }
        // In a generation region, by the region's own placement rules.
        ("BlockState", "canSurvive") if matches!(argument(arguments[0]), Some(Object::GenLevel(_))) => {
            let Some(Object::GenLevel(region)) = argument(arguments[0]) else { return None };
            let placed = state_id(this)?.to_state();
            let pos = position(argument(arguments[1]))?;
            // SAFETY: the region is lent for the placement that made the object.
            unsafe { &*region }.can_place_at(placed, &pos).into()
        }
        // `Vec3`, as vanilla computes it in doubles.
        ("Vec3", "<init>") => add(Object::Vec3(
            f64::from_bits(arguments[0] as u64),
            f64::from_bits(arguments[1] as u64),
            f64::from_bits(arguments[2] as u64),
        )),
        ("Vec3", "atLowerCornerOf") => {
            let pos = position(argument(arguments[0]))?;
            add(Object::Vec3(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z)))
        }
        ("Vec3", "normalize") => match this? {
            Object::Vec3(x, y, z) => {
                let length = (x * x + y * y + z * z).sqrt();
                // Vanilla's bound is the float `1.0E-5F`.
                if length < f64::from(1.0e-5_f32) {
                    add(Object::Vec3(0.0, 0.0, 0.0))
                } else {
                    add(Object::Vec3(x / length, y / length, z / length))
                }
            }
            _ => return None,
        },
        ("Vec3", "scale") => match this? {
            Object::Vec3(x, y, z) => {
                let factor = f64::from_bits(arguments[0] as u64);
                add(Object::Vec3(x * factor, y * factor, z * factor))
            }
            _ => return None,
        },
        ("Vec3", "add") if slot.descriptor.starts_with("(Lnet/minecraft/world/phys/Vec3;)") => {
            match (this?, argument(arguments[0])?) {
                (Object::Vec3(x, y, z), Object::Vec3(a, b, c)) => add(Object::Vec3(x + a, y + b, z + c)),
                _ => return None,
            }
        }
        ("Vec3", "x" | "y" | "z" | "get.x" | "get.y" | "get.z") => match this? {
            Object::Vec3(x, y, z) => match name.trim_start_matches("get.") {
                "x" => x,
                "y" => y,
                _ => z,
            }
            .to_bits() as i64,
            _ => return None,
        },
        ("Vec3", "instanceof") => matches!(this, Some(Object::Vec3(..))).into(),
        // `BlockPos.containing(position)`: each coordinate floored.
        ("BlockPos", "containing") if slot.descriptor.starts_with("(Lnet/minecraft/core/Position;)") => {
            match argument(arguments[0])? {
                Object::Vec3(x, y, z) => add(Object::Pos(x.floor() as i32, y.floor() as i32, z.floor() as i32)),
                _ => return None,
            }
        }
        ("BlockState", "canSurvive") => {
            let id = state_id(this)?;
            let world = world(argument(arguments[0]))?;
            let pos = position(argument(arguments[1]))?;
            let accessor: &dyn BlockAccessor = world.as_ref();
            world
                .block_registry
                .can_place_at(
                    None,
                    Some(&world),
                    accessor,
                    None,
                    Block::from_state_id(id),
                    id.to_state(),
                    &pos,
                    None,
                    None,
                )
                .into()
        }
        ("RedstoneWireBlock", "static.POWER") => {
            constant(Object::Power, |known| matches!(known, Object::Power))
        }
        ("BlockStateProperties", "static.FACING" | "static.HORIZONTAL_FACING" | "static.LIT" | "static.WATERLOGGED") => {
            let key = match name {
                "static.FACING" | "static.HORIZONTAL_FACING" => "facing",
                "static.LIT" => "lit",
                _ => "waterlogged",
            };
            constant(Object::StateProperty(key), |known| matches!(known, Object::StateProperty(other) if *other == key))
        }
        ("BlockState" | "BlockBehaviour$BlockStateBase" | "StateHolder", "hasProperty") => match argument(arguments[0])? {
            Object::StateProperty(key) => state_property(state_id(this)?, key).is_some().into(),
            Object::ModProperty(key, ..) => state_property(state_id(this)?, &key).is_some().into(),
            Object::Power => (Block::from_state_id(state_id(this)?) == &Block::REDSTONE_WIRE).into(),
            _ => return None,
        },
        ("BlockState" | "StateHolder", "getProperties") => {
            // shortcut: a mod's block only; list the engine's own when a mod asks for theirs.
            let info = Block::from_state_id(state_id(this)?).dynamic_info()?;
            let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for of in &info.registration.properties {
                use pumpkin_data::block_registry::PropertyKind;
                let values = match &of.kind {
                    PropertyKind::Bool => vec!["true".to_owned(), "false".to_owned()],
                    PropertyKind::Int { min, max } => (*min..=*max).map(|value| value.to_string()).collect(),
                    PropertyKind::Enum(values) => values.clone(),
                };
                let property = add(Object::ModProperty(of.name.clone(), values, None));
                pumpkin_hybrid_compat::aot::general_runtime::list_push(list, property)?;
            }
            list
        }
        ("BlockState" | "StateHolder", "getValue") => state_value(state_id(this)?, argument(arguments[0])?)?,
        ("BlockState" | "StateHolder", "setValue") => {
            let id = state_id(this)?;
            let set_redstone_power = || {
                (Block::from_state_id(id) == &Block::REDSTONE_WIRE).then_some(())?;
                let power = u8::try_from(read_integer(arguments[1])?)
                    .ok()
                    .filter(|power| *power <= 15)?;
                let mut wire = RedstoneWireLikeProperties::from_state_id(id);
                wire.power = power;
                Some(state(wire.to_state_id(&Block::REDSTONE_WIRE).as_raw()))
            };
            let scalar_value = || match argument(arguments[1]) {
                Some(Object::Direction(side)) => Some(match side {
                    BlockDirection::Down => "down",
                    BlockDirection::Up => "up",
                    BlockDirection::North => "north",
                    BlockDirection::South => "south",
                    BlockDirection::West => "west",
                    BlockDirection::East => "east",
                }),
                _ if pumpkin_hybrid_compat::aot::general_runtime::boolean(true) == Some(arguments[1]) => Some("true"),
                _ if pumpkin_hybrid_compat::aot::general_runtime::boolean(false) == Some(arguments[1]) => Some("false"),
                _ => None,
            };
            match argument(arguments[0])? {
                Object::Power => set_redstone_power()?,
                Object::ModProperty(key, ..) if key == "power" && Block::from_state_id(id) == &Block::REDSTONE_WIRE => {
                    set_redstone_power()?
                }
                Object::StateProperty(key) => state(with_property(id, key, scalar_value()?)?.as_raw()),
                Object::ModProperty(key, values, _) => {
                    let owned;
                    let value = if let Some(value) = scalar_value() {
                        value
                    } else if let Some(n) = read_integer(arguments[1]) {
                        owned = n.to_string();
                        if !values.contains(&owned) {
                            return None;
                        }
                        &owned
                    } else {
                        owned = deferred::state_value(arguments[1])?;
                        &owned
                    };
                    state(with_property(id, &key, value)?.as_raw())
                }
                _ => return None,
            }
        }
        // Vanilla's `Mth`, by its overloads: floats and doubles cross as their bits.
        ("Mth", "sqrt") if slot.descriptor == "(F)F" => i64::from(float(arguments[0]).sqrt().to_bits()),
        ("Mth", "abs") if slot.descriptor == "(I)I" => i64::from((arguments[0] as i32).wrapping_abs()),
        ("Mth", "abs") if slot.descriptor == "(F)F" => i64::from(float(arguments[0]).abs().to_bits()),
        ("Mth", "floor") if slot.descriptor == "(D)I" => i64::from(f64::from_bits(arguments[0] as u64).floor() as i32),
        ("Mth", "floor") if slot.descriptor == "(F)I" => i64::from(float(arguments[0]).floor() as i32),
        ("Mth", "ceil") if slot.descriptor == "(D)I" => i64::from(f64::from_bits(arguments[0] as u64).ceil() as i32),
        ("Mth", "ceil") if slot.descriptor == "(F)I" => i64::from(float(arguments[0]).ceil() as i32),
        ("Mth", "square") if slot.descriptor == "(I)I" => {
            i64::from((arguments[0] as i32).wrapping_mul(arguments[0] as i32))
        }
        ("Mth", "square") if slot.descriptor == "(J)J" => arguments[0].wrapping_mul(arguments[0]),
        ("Mth", "square") if slot.descriptor == "(F)F" => {
            let value = float(arguments[0]);
            i64::from((value * value).to_bits())
        }
        ("Mth", "square") if slot.descriptor == "(D)D" => {
            let value = f64::from_bits(arguments[0] as u64);
            (value * value).to_bits() as i64
        }
        ("Mth", "wrapDegrees") if slot.descriptor == "(F)F" => {
            let mut value = float(arguments[0]) % 360.0;
            if value >= 180.0 {
                value -= 360.0;
            }
            if value < -180.0 {
                value += 360.0;
            }
            i64::from(value.to_bits())
        }
        ("Mth", "wrapDegrees") if slot.descriptor == "(D)D" => {
            let mut value = f64::from_bits(arguments[0] as u64) % 360.0;
            if value >= 180.0 {
                value -= 360.0;
            }
            if value < -180.0 {
                value += 360.0;
            }
            value.to_bits() as i64
        }
        ("Mth", "wrapDegrees") if slot.descriptor == "(I)I" => {
            let mut value = (arguments[0] as i32) % 360;
            if value >= 180 {
                value -= 360;
            }
            if value < -180 {
                value += 360;
            }
            i64::from(value)
        }
        // Vanilla's table of sines: 65536 steps of the circle.
        // shortcut: the table from Rust's `sin`, which may differ from Java's `Math.sin` in an
        // entry's last bit before the float cast; compare with Java's table if a mod relies on one.
        ("Mth", "sin" | "cos") if slot.descriptor == "(F)F" => {
            let step = (float(arguments[0]) * 10430.378_f32) as i32;
            let index = if name == "cos" { step.wrapping_add(16384) } else { step } & 65535;
            let sine = ((f64::from(index) * std::f64::consts::PI * 2.0 / 65536.0).sin()) as f32;
            i64::from(sine.to_bits())
        }
        ("Mth", "getSeed") if slot.descriptor == "(III)J" => {
            let (x, y, z) = (arguments[0] as i32, arguments[1] as i32, arguments[2] as i32);
            let mut seed = i64::from(x.wrapping_mul(3_129_871)) ^ i64::from(z).wrapping_mul(116_129_781) ^ i64::from(y);
            seed = seed.wrapping_mul(seed).wrapping_mul(42_317_861).wrapping_add(seed.wrapping_mul(11));
            seed >> 16
        }
        ("Mth", "getSeed") if slot.descriptor == "(Lnet/minecraft/core/Vec3i;)J" => match argument(arguments[0])? {
            Object::Pos(x, y, z) => {
                let mut seed = i64::from(x.wrapping_mul(3_129_871)) ^ i64::from(z).wrapping_mul(116_129_781) ^ i64::from(y);
                seed = seed.wrapping_mul(seed).wrapping_mul(42_317_861).wrapping_add(seed.wrapping_mul(11));
                seed >> 16
            }
            _ => return None,
        },
        ("Mth", "clamp") if slot.descriptor == "(III)I" => {
            let (value, low, high) = (
                arguments[0] as i32,
                arguments[1] as i32,
                arguments[2] as i32,
            );
            i64::from(if value < low { low } else { value.min(high) })
        }
        ("Direction", _) if name.starts_with("static.") => direction(match name {
            "static.DOWN" => BlockDirection::Down,
            "static.UP" => BlockDirection::Up,
            "static.NORTH" => BlockDirection::North,
            "static.SOUTH" => BlockDirection::South,
            "static.WEST" => BlockDirection::West,
            "static.EAST" => BlockDirection::East,
            _ => return None,
        }),
        // Vanilla's order: down, up, north, south, west, east.
        ("Direction", "values") => object_array(&[
            BlockDirection::Down,
            BlockDirection::Up,
            BlockDirection::North,
            BlockDirection::South,
            BlockDirection::West,
            BlockDirection::East,
        ]
        .map(direction)),
        ("Direction", "instanceof") => matches!(this, Some(Object::Direction(_))).into(),
        ("Direction", "getStepX" | "getStepY" | "getStepZ") => match this? {
            Object::Direction(side) => {
                let step = side.to_offset();
                i64::from(match name {
                    "getStepX" => step.x,
                    "getStepY" => step.y,
                    _ => step.z,
                })
            }
            _ => return None,
        },
        ("Direction", "getAxisDirection") => match this? {
            Object::Direction(side) => {
                let step = side.to_offset();
                axis_direction(step.x + step.y + step.z > 0)
            }
            _ => return None,
        },
        // Clockwise about the vertical axis: north, east, south, west.
        ("Direction", "getClockWise") => match this? {
            Object::Direction(side) => direction(match side {
                BlockDirection::North => BlockDirection::East,
                BlockDirection::East => BlockDirection::South,
                BlockDirection::South => BlockDirection::West,
                BlockDirection::West => BlockDirection::North,
                // Vanilla throws for up and down.
                _ => return None,
            }),
            _ => return None,
        },
        ("Direction", "getCounterClockWise") => match this? {
            Object::Direction(side) => direction(match side {
                BlockDirection::North => BlockDirection::West,
                BlockDirection::West => BlockDirection::South,
                BlockDirection::South => BlockDirection::East,
                BlockDirection::East => BlockDirection::North,
                _ => return None,
            }),
            _ => return None,
        },
        // Yaw in degrees: south 0, west 90, north 180, east 270.
        ("Direction", "toYRot") => match this? {
            Object::Direction(side) => {
                let yaw: f32 = match side {
                    BlockDirection::South => 0.0,
                    BlockDirection::West => 90.0,
                    BlockDirection::North => 180.0,
                    BlockDirection::East => 270.0,
                    _ => return None,
                };
                i64::from(yaw.to_bits())
            }
            _ => return None,
        },
        ("Direction", "fromYRot") => {
            let yaw = f64::from_bits(arguments[0] as u64);
            let index = ((yaw / 90.0 + 0.5).floor() as i64).rem_euclid(4);
            direction([BlockDirection::South, BlockDirection::West, BlockDirection::North, BlockDirection::East][index as usize])
        }
        // `byName`: the direction of that lowercase name, else `null`.
        ("Direction", "byName") => {
            let name = read_string(arguments[0]).unwrap_or_default();
            BlockDirection::all()
                .into_iter()
                .find(|side| format!("{side:?}").eq_ignore_ascii_case(&name))
                .map_or(0, direction)
        }
        // The enum's own: its constant's name and index, as `Direction`'s order.
        ("Direction", "name") => match this? {
            Object::Direction(side) => direction_name(side),
            _ => return None,
        },
        ("Direction", "valueOf") => {
            let name = read_string(arguments[0])?;
            let side = BlockDirection::all()
                .into_iter()
                .find(|side| format!("{side:?}").to_uppercase() == name)?;
            direction(side)
        }
        ("Direction", "ordinal") => match this? {
            Object::Direction(side) => i64::from(side as u8),
            _ => return None,
        },
        ("Direction", "getOpposite") => match this? {
            Object::Direction(side) => direction(side.opposite()),
            _ => return None,
        },
        ("Direction", "getAxis") => match this? {
            Object::Direction(side) => {
                let axis = axis(side);
                constant(
                    Object::Axis(axis),
                    |known| matches!(known, Object::Axis(other) if *other == axis),
                )
            }
            _ => return None,
        },
        ("Direction$Axis", "getPlane") => match this? {
            Object::Axis(axis) => plane(u8::from(axis == 1)),
            _ => return None,
        },
        ("Direction$Axis", "ordinal") => match this? {
            Object::Axis(axis) => i64::from(axis),
            _ => return None,
        },
        ("Direction$Plane", "static.HORIZONTAL") => plane(0),
        ("Direction$Plane", "static.VERTICAL") => plane(1),
        ("Direction$Plane", "values") => object_array(&[plane(0), plane(1)]),
        ("Direction$Plane", "ordinal") => match this? {
            Object::Plane(ordinal) => i64::from(ordinal),
            _ => return None,
        },
        // The plane's directions in vanilla's order, which the module makes a stream of.
        ("Direction$Plane", "stream") => match this? {
            Object::Plane(0) => object_array(
                &[BlockDirection::North, BlockDirection::East, BlockDirection::South, BlockDirection::West]
                    .map(direction),
            ),
            Object::Plane(_) => object_array(&[BlockDirection::Up, BlockDirection::Down].map(direction)),
            _ => return None,
        },
        ("Direction$AxisDirection", "static.POSITIVE") => axis_direction(true),
        ("Direction$AxisDirection", "static.NEGATIVE") => axis_direction(false),
        ("Direction$AxisDirection", "ordinal") => match this? {
            Object::AxisDirection(positive) => i64::from(!positive),
            _ => return None,
        },
        // `Direction.get(axisDirection, axis)`.
        ("Direction", "get") => match (argument(arguments[0])?, argument(arguments[1])?) {
            (Object::AxisDirection(positive), Object::Axis(axis)) => direction(match (axis, positive) {
                (0, true) => BlockDirection::East,
                (0, false) => BlockDirection::West,
                (1, true) => BlockDirection::Up,
                (1, false) => BlockDirection::Down,
                (_, true) => BlockDirection::South,
                (_, false) => BlockDirection::North,
            }),
            _ => return None,
        },
        ("BlockPos" | "Vec3i", "get") if slot.descriptor.starts_with("(Lnet/minecraft/core/Direction$Axis;)") => {
            match (this?, argument(arguments[0])?) {
                (Object::Pos(x, y, z), Object::Axis(axis)) => i64::from([x, y, z][usize::from(axis.min(2))]),
                _ => return None,
            }
        }
        // X, Y, Z, as vanilla orders them.
        ("Direction$Axis", "values") => object_array(&[0_u8, 1, 2].map(|axis| {
            constant(Object::Axis(axis), |known| matches!(known, Object::Axis(other) if *other == axis))
        })),
        ("Direction$Axis", "isHorizontal") => match this? {
            Object::Axis(axis) => (axis != 1).into(),
            _ => return None,
        },
        ("InstantNeighborUpdater", "<init>") => {
            add(Object::Updater(world(argument(arguments[0]))?))
        }
        ("NeighborUpdater" | "InstantNeighborUpdater", "neighborChanged") => match this? {
            Object::Updater(world) => {
                let pos = position(argument(arguments[0]))?;
                let Object::Block(source) = argument(arguments[1])? else {
                    return None;
                };
                world.neighbor_changed_now(&pos, source);
                0
            }
            _ => return None,
        },
        // `shapeUpdate(direction, neighborState, pos, neighborPos, flags, limit)`.
        ("NeighborUpdater" | "InstantNeighborUpdater", "shapeUpdate") => match this? {
            Object::Updater(world) => {
                let Object::Direction(side) = argument(arguments[0])? else {
                    return None;
                };
                let neighbor = state_id(argument(arguments[1]))?;
                let pos = position(argument(arguments[2]))?;
                let neighbor_pos = position(argument(arguments[3]))?;
                world.shape_update_now(&pos, side, &neighbor_pos, neighbor, flags(arguments[4]));
                0
            }
            _ => return None,
        },
        // `Block.dropResources(state, level, pos)`: the block's loot, with no tool.
        ("Block", "dropResources") => {
            let id = state_id(argument(arguments[0]))?;
            let world = world(argument(arguments[1]))?;
            let pos = position(argument(arguments[2]))?;
            pumpkin_core::block::drop_loot(
                &world,
                Block::from_state_id(id),
                &pos,
                false,
                &pumpkin_core::world::loot::LootContextParameters {
                    world: Some(&world),
                    block_state: Some(id.to_state()),
                    ..Default::default()
                },
            );
            0
        }
        ("ServerLevel" | "Level", "setBlock") => {
            let world = world(this)?;
            let pos = position(argument(arguments[0]))?;
            let new = state_id(argument(arguments[1]))?;
            let old = world.get_block_state_id(&pos);
            world.set_block_state(&pos, new, flags(arguments[2]));
            (old != new).into()
        }
        // A loaded level's heightmaps, as vanilla's: the first free height above the column's
        // top block of the type, by the generation's own tests.
        ("ServerLevel" | "Level", "getHeight")
            if slot.descriptor == "(Lnet/minecraft/world/level/levelgen/Heightmap$Types;II)I" =>
        {
            let (Some(world), Some(Object::HeightmapType(kind))) = (world(this), argument(arguments[0])) else {
                return None;
            };
            let (x, z) = (arguments[1] as i32, arguments[2] as i32);
            let (min, top) = (world.dimension.min_y, world.dimension.min_y + world.dimension.height);
            let counts = |id: BlockStateId| {
                let state = id.to_state();
                let block = pumpkin_data::BlockId::from_state_id(id);
                let blocks = pumpkin_data::block_properties::blocks_movement(state, block);
                match kind {
                    "WORLD_SURFACE" | "WORLD_SURFACE_WG" => !state.is_air(),
                    "OCEAN_FLOOR" | "OCEAN_FLOOR_WG" => blocks,
                    "MOTION_BLOCKING" => blocks || state.is_liquid(),
                    _ => (blocks || state.is_liquid()) && !block.has_tag(pumpkin_data::tag::Block::MINECRAFT_LEAVES),
                }
            };
            let found = (min..top)
                .rev()
                .find(|&y| counts(world.get_block_state_id(&BlockPos(Vector3::new(x, y, z)))));
            i64::from(found.map_or(min, |y| y + 1))
        }
        ("ServerLevel" | "Level", "getBlockEntity") => {
            let (world, pos) = (world(this)?, position(argument(arguments[0]))?);
            match world.get_block_entity(&pos) {
                Some(entity) => add(Object::EngineBlockEntity(entity, world)),
                None => block_entity(world.get_block_state_id(&pos)),
            }
        }
        ("ServerLevel" | "Level", "isEmptyBlock") => {
            let (world, pos) = (world(this)?, position(argument(arguments[0]))?);
            world.get_block_state_id(&pos).to_state().is_air().into()
        }
        ("ServerLevel" | "Level", "getSeaLevel") => i64::from(world(this)?.sea_level),
        ("ServerLevel" | "Level", "getSeed") => world(this)?.level.seed.0 as i64,
        ("ServerLevel" | "Level" | "ChunkSource", "hasChunk") if slot.descriptor == "(II)Z" => {
            let world = world(this)?;
            let (x, z) = (arguments[0] as i32, arguments[1] as i32);
            world.has_chunks_at(x << 4, z << 4, x << 4, z << 4).into()
        }
        ("ServerLevel" | "Level", "hasChunkAt") if slot.descriptor.starts_with("(Lnet/minecraft/core/BlockPos;)") => {
            world(this)?.is_loaded(&position(argument(arguments[0]))?).into()
        }
        // `setBlockAndUpdate`: `setBlock` with vanilla's default flags, 3.
        ("ServerLevel" | "Level", "setBlockAndUpdate") => {
            let world = world(this)?;
            let pos = position(argument(arguments[0]))?;
            let new = state_id(argument(arguments[1]))?;
            let old = world.get_block_state_id(&pos);
            world.set_block_state(&pos, new, flags(3));
            (old != new).into()
        }
        ("ServerLevel" | "Level", "removeBlock") => {
            let world = world(this)?;
            let pos = position(argument(arguments[0]))?;
            let old = world.get_block_state_id(&pos);
            // The fluid's own block, as `FluidState.createLegacyBlock`: air for none, the
            // liquid itself, or a source of water where a block was waterlogged.
            let new = if fluid_of(old).id == pumpkin_data::fluid::Fluid::EMPTY.id {
                BlockStateId::new(0)?
            } else if pumpkin_data::fluid::Fluid::from_state_id(old).is_some() {
                old
            } else {
                pumpkin_data::Block::WATER.default_state.id
            };
            world.set_block_state(&pos, new, flags(3 | if arguments[1] != 0 { 64 } else { 0 }));
            (old != new).into()
        }
        (
            "DimensionType",
            "ultraWarm" | "natural" | "piglinSafe" | "bedWorks" | "hasRaids" | "ambientLight" | "hasCeiling" | "hasSkyLight"
            | "minY" | "height" | "logicalHeight" | "coordinateScale",
        )
            if matches!(this, Some(Object::LevelDimension(_))) =>
        {
            let Some(Object::LevelDimension(world)) = this else { return None };
            let dimension = &world.dimension;
            match name {
                "hasCeiling" => dimension.has_ceiling.into(),
                // As vanilla's three dimensions have them; Pumpkin's keeps none.
                "ultraWarm" | "piglinSafe" => i64::from(dimension.minecraft_name.ends_with("nether")),
                "natural" | "bedWorks" => i64::from(!dimension.minecraft_name.ends_with("nether") && !dimension.minecraft_name.ends_with("end")),
                "hasRaids" => i64::from(!dimension.minecraft_name.ends_with("nether")),
                "ambientLight" => dimension.ambient_light.to_bits().into(),
                "hasSkyLight" => dimension.has_skylight.into(),
                "minY" => i64::from(dimension.min_y),
                "height" => i64::from(dimension.height),
                "logicalHeight" => i64::from(dimension.logical_height),
                _ => dimension.coordinate_scale.to_bits() as i64,
            }
        }
        // `DoublePlantBlock.placeAt(level, state, pos, flags)`: its lower half at `pos` and its
        // upper half above, each waterlogged where water is, as vanilla's.
        ("DoublePlantBlock", "placeAt") => {
            let level = argument(arguments[0])?;
            let plant = state_id(argument(arguments[1]))?;
            let pos = position(argument(arguments[2]))?;
            let above = BlockPos(Vector3::new(pos.0.x, pos.0.y + 1, pos.0.z));
            let read = |at: &BlockPos| -> Option<BlockStateId> {
                match &level {
                    Object::World(world) => Some(world.get_block_state_id(at)),
                    // SAFETY: the region is lent for the placement that made the object.
                    Object::GenLevel(region) => Some(unsafe { &mut **region }.block_state(&at.0)),
                    _ => None,
                }
            };
            for (at, half) in [(pos, "lower"), (above, "upper")] {
                let mut placed = with_property(plant, "half", half)?;
                if let Some(wet) = with_property(
                    placed,
                    "waterlogged",
                    if fluid_of(read(&at)?).id == pumpkin_data::fluid::Fluid::WATER.id { "true" } else { "false" },
                ) {
                    placed = wet;
                }
                match &level {
                    Object::World(world) => {
                        world.set_block_state(&at, placed, flags(arguments[3]));
                    }
                    // SAFETY: as above.
                    Object::GenLevel(region) => {
                        unsafe { &mut **region }.set_block_state(&at.0, placed.to_state());
                    }
                    _ => return None,
                }
            }
            0
        }
        ("WorldGenRegion", "instanceof") => matches!(this, Some(Object::GenLevel(_))).into(),
        ("ServerLevel" | "Level", "isOutsideBuildHeight") => {
            let world = world(this)?;
            let y = match argument(arguments[0]) {
                Some(Object::Pos(_, y, _)) => y,
                _ if slot.descriptor == "(I)Z" => arguments[0] as i32,
                _ => return None,
            };
            let min = world.dimension.min_y;
            (y < min || y >= min + world.dimension.height).into()
        }
        _ => return serve_command(slot, receiver, arguments),
    })
}

/// The classes and interfaces a vanilla block's object is an instance of, by simple name,
/// below `Block`: `block_classes.tsv`, which Minecraft 26.3's registry gives after its
/// bootstrap (`BuiltInRegistries.BLOCK`, each block's class chain and interfaces).
fn block_classes(name: &str) -> &'static [&'static str] {
    static TABLE: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            include_str!("server_mixins/block_classes.tsv")
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split('\t');
                    Some((fields.next()?, fields.collect()))
                })
                .collect()
        })
        .get(name)
        .map_or(&[], Vec::as_slice)
}

/// `getBlockEntity` at a block: null for a block that is no `EntityBlock`, as vanilla's;
/// otherwise an object the module can only test (nothing of a block entity is served yet).
fn block_entity(state: BlockStateId) -> i64 {
    if block_classes(Block::from_state_id(state).name).contains(&"EntityBlock") {
        add(Object::Inert)
    } else {
        0
    }
}

/// Any world of the scope, for a slot whose receiver carries none.
fn any_world() -> Option<Arc<World>> {
    SCOPE.with(|scope| {
        scope.borrow().iter().find_map(|object| match object {
            Object::World(world) => Some(world.clone()),
            _ => None,
        })
    })
}

/// The handler at the head of `MinecraftServer.saveAllChunks`.
static SAVE: OnceLock<ServerInjection> = OnceLock::new();

struct Save;

impl SaveHooks for Save {
    fn save_all_chunks(&self, server: &Server, suppress_log: bool, flush: bool, force: bool) {
        save(server, suppress_log, flush, force);
    }
}

/// Runs the mod's save handler on the server, as vanilla's `saveAllChunks` does.
fn save(server: &Server, suppress_log: bool, flush: bool, force: bool) {
    let (Some(module), Some(injection)) = (MODULE.get(), SAVE.get()) else {
        return;
    };
    let Some(server) = server
        .worlds
        .load()
        .first()
        .and_then(|world| world.server.upgrade())
    else {
        return;
    };
    let words = [
        add(Object::Server(server)),
        i64::from(suppress_log),
        i64::from(flush),
        i64::from(force),
        add(Object::Callback(Rc::new(Cell::new(false)))),
    ];
    run(module, injection, &words);
}

/// Fabric API's `BiomeModificationImpl`, whose `finalizeWorldGen` runs the biome
/// modifications, and the handler a mod injects at its start.
const BIOME_MODIFICATION: &str = "net/fabricmc/fabric/impl/biome/modification/BiomeModificationImpl";
static BIOME_START: OnceLock<ServerInjection> = OnceLock::new();

/// Fabric API's biome modifications of the code mods, as `finalizeWorldGen` runs them once the
/// biomes are installed: the handler injected at its start, then each modifier. What they add
/// and remove, as (biome, step, placed feature).
#[allow(clippy::type_complexity)]
pub(super) fn biome_modifications(
    placed: &super::placed_features::InstalledFeatures,
) -> Result<(
    Vec<(u8, usize, pumpkin_data::placed_feature::PlacedFeature)>,
    Vec<(u8, usize, pumpkin_data::placed_feature::PlacedFeature)>,
)> {
    if let (Some(module), Some(injection)) = (MODULE.get(), BIOME_START.get()) {
        let words = [
            add(Object::RegistryAccess),
            add(Object::Callback(Rc::new(Cell::new(false)))),
        ];
        module
            .in_permanent_arena(|| run(module, injection, &words))?
            .ok_or("el gancho de inicio de las modificaciones de biomas falló")?;
    }
    let (additions, removals) =
        biome_modifications::run().ok_or("las modificaciones de biomas de los mods fallaron")?;
    let skip_data = std::env::var_os("PUMPKIN_AOT_SKIP_DATA").is_some();
    let resolve = |changes: Vec<(u8, usize, String)>| {
        changes
            .into_iter()
            .filter_map(|(biome, step, id)| match placed.biome_placements.get(&id) {
                Some((feature, _)) => Some(Ok((biome, step, *feature))),
                None if skip_data => None,
                None => Some(Err(format!("modificación de biomas: placed_feature {id} ausente"))),
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    };
    Ok((resolve(additions)?, resolve(removals)?))
}

/// The handler that registers the mod's commands in `Commands`' constructor.
static COMMANDS_INIT: OnceLock<ServerInjection> = OnceLock::new();

/// The plugin that registers the commands of the JAR installed with `install`, when its
/// mixins or its `CommandRegistrationCallback`s add any.
pub(super) fn command_loader() -> Result<Option<PilotLoader>> {
    let Some((jar, directory)) = CODE.get() else {
        return Ok(None);
    };
    let callbacks = COMMAND_CALLBACKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let listens = LIFECYCLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|(event, _)| {
            matches!(event, Lifecycle::PlayerJoin | Lifecycle::LevelTickStart | Lifecycle::ServerTickStart | Lifecycle::ServerTickEnd)
        });
    if COMMANDS_INIT.get().is_none()
        && callbacks.is_empty()
        && !collective::installed()
        && !listens
        && !neoforge::installed()
    {
        return Ok(None);
    }
    // A NeoForge mod has no `fabric.mod.json`: the plugin takes its first mod's id.
    let (id, version) = match pumpkin_hybrid_compat::aot::fabric_identity(jar) {
        Ok(identity) => identity,
        Err(_) if neoforge::installed() => {
            let found = pumpkin_hybrid_compat::aot::neoforge_mods(jar, neoforge::fml())?;
            let id = found.first().ok_or("NeoForge: un JAR sin @Mod")?.id.clone();
            (id, "1".to_owned())
        }
        Err(error) => return Err(error),
    };
    Ok(Some(PilotLoader::new(
        jar.clone(),
        vec![(directory.clone(), true)],
        Arc::new(CodeCommands {
            injection: COMMANDS_INIT.get().cloned(),
            callbacks,
        }),
        metadata(&id, &version, ""),
    )))
}

struct CodeCommands {
    injection: Option<ServerInjection>,
    callbacks: Vec<i64>,
}

impl Plugin for CodeCommands {
    fn on_load(&self, context: Arc<Context>) -> PluginFuture<'_, std::result::Result<(), String>> {
        Box::pin(async move {
            let module = MODULE.get().ok_or("sin módulo de mixins del servidor")?;
            context.register_event_blocking::<PlayerJoinEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            context.register_event_blocking::<ServerTickStartEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            // Each only where a mod listens to what it fires.
            let listens = |event| {
                neoforge::installed()
                    || LIFECYCLE.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|(kind, _)| *kind == event)
            };
            if listens(Lifecycle::ServerTickEnd) || engine_hooks::ticks_players() {
                context.register_event_blocking::<ServerTickEndEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            }
            if listens(Lifecycle::ConnectionDisconnect) {
                context.register_event_blocking::<PlayerLeaveEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            }
            if listens(Lifecycle::AfterRespawn) {
                context.register_event_blocking::<PlayerRespawnEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            }
            if listens(Lifecycle::ChangeWorld) {
                context.register_event_blocking::<PlayerChangedWorldEvent, _>(Arc::new(networking::Receiver), EventPriority::Normal);
            }
            if networking::receives() {
                context.register_event_blocking::<PlayerCustomPayloadEvent, _>(Arc::new(networking::Receiver), EventPriority::Normal);
            }
            if neoforge::installed() {
                context.register_event_blocking::<BlockBreakEvent, _>(Arc::new(CodeEvents), EventPriority::Normal);
            }
            // `Commands`' constructor, where a mixin registers on its dispatcher and Fabric API
            // calls the `CommandRegistrationCallback`s with the dispatcher, the registries and
            // the selection.
            module
                .in_permanent_arena(|| {
                    if let Some(injection) = &self.injection {
                        let words = [
                            add(Object::Commands),
                            0,
                            0,
                            add(Object::Callback(Rc::new(Cell::new(false)))),
                        ];
                        run(module, injection, &words)?;
                    }
                    for &callback in &self.callbacks {
                        let words = [
                            add(Object::Dispatcher),
                            add(Object::RegistryAccess),
                            add(Object::Selection),
                        ];
                        match module.run_lambda(callback, &words)? {
                            Ok((0, _)) => {}
                            Ok((status, _)) => {
                                warn(&format!("CommandRegistrationCallback falló con estado {status}"));
                                return None;
                            }
                            Err(error) => {
                                warn(&format!("CommandRegistrationCallback lanzó: {error}"));
                                return None;
                            }
                        }
                    }
                    Some(())
                })
                .map_err(|error| error.to_string())?
                .ok_or("el registro de comandos del mod falló")?;
            // NeoForge's `RegisterCommandsEvent`, on the game's bus, with the same dispatcher.
            neoforge::post(None, &neoforge::Event::RegisterCommands, true);
            let trees = REGISTERED.with(|registered| std::mem::take(&mut *registered.borrow_mut()));
            let plugin = context.get_metadata().name.clone();
            let mut nodes: Vec<CommandDetachedNode> = trees
                .iter()
                .map(|tree| {
                    let mut node: CommandDetachedNode =
                        configure(command(tree.name.clone(), ""), tree).into();
                    node.meta.source = Some(plugin.clone());
                    node
                })
                .collect();
            // Collective registers its command from its own initializer, after the mods'.
            nodes.extend(collective::command_nodes());
            if let Some(world) = context.server.worlds.load().first() {
                nodes.extend(game_rules::command_node(world.level.level_folder.root_folder.clone()));
            }
            let dispatchers = &context.server.command_dispatcher;
            let mut conflict = None;
            dispatchers.rcu(|dispatcher| {
                conflict = trees
                    .iter()
                    .find(|tree| dispatcher.has_command(&tree.name))
                    .map(|tree| tree.name.clone());
                if conflict.is_some() {
                    return Arc::clone(dispatcher);
                }
                let mut dispatcher = (**dispatcher).clone();
                for node in &nodes {
                    dispatcher.register(node.clone());
                }
                Arc::new(dispatcher)
            });
            if let Some(name) = conflict {
                return Err(format!("El comando /{name} ya está registrado"));
            }
            context.reload_commands_for_everyone();
            Ok(())
        })
    }
}

/// Fires Fabric's player and level tick events from Pumpkin's.
struct CodeEvents;

impl EventRwHandler<PlayerJoinEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerJoinEvent,
    ) -> BoxFuture<'a, ()> {
        let player = event.player.clone();
        Box::pin(async move {
            networking::joined(server, &player);
            fire(Lifecycle::PlayerJoin, &|| vec![add(Object::Player(player.clone()))]);
            neoforge::player_joined(&player);
        })
    }
}

impl EventRwHandler<ServerTickStartEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut ServerTickStartEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            menus::answer();
            fire(Lifecycle::ServerTickStart, &|| vec![add(Object::Server(server.clone()))]);
            for world in server.worlds.load().iter() {
                fire(Lifecycle::LevelTickStart, &|| vec![add(Object::World(world.clone()))]);
            }
            neoforge::server_tick(server, true);
        })
    }
}

/// NeoForge's tick, player and block events from Pumpkin's.
impl EventRwHandler<ServerTickEndEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            engine_hooks::players_ticked(server);
            effects::ticked(server);
            living::ticked();
            fire(Lifecycle::ServerTickEnd, &|| vec![add(Object::Server(server.clone()))]);
            neoforge::server_tick(server, false);
            if let Some(module) = MODULE.get()
                && collective::installed()
            {
                collective::server_ticked(module);
            }
        })
    }
}

impl EventRwHandler<PlayerLeaveEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            networking::left(server, &event.player);
            neoforge::player_left(&event.player);
        })
    }
}

impl EventRwHandler<PlayerRespawnEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerRespawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // Pumpkin keeps the player's object, where Minecraft makes another.
            fire(Lifecycle::AfterRespawn, &|| {
                let player = || add(Object::Player(event.player.clone()));
                vec![player(), player(), event.alive.into()]
            });
            neoforge::player_respawned(&event.player, event.alive);
        })
    }
}

impl EventRwHandler<BlockBreakEvent> for CodeEvents {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockBreakEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // NeoForge posts it for a player's break only.
            if let Some(player) = event.player.clone()
                && neoforge::block_broken(&player, event.block_position)
            {
                event.cancelled = true;
            }
        })
    }
}

/// A Brigadier node as Pumpkin's: its requirement, executor and children.
fn configure<B: ArgumentBuilder>(mut builder: B, spec: &Spec) -> B {
    // Vanilla's `LevelBasedPermissionSet`: the console has every level.
    if let Some(level) = spec.level {
        builder = builder.requires(Requirement(Arc::new(move |source: &CommandSource| {
            source
                .player_or_none()
                .is_none_or(|player| player.permission_lvl.load() as u8 >= level)
        })));
    }
    if let Some(call) = spec.requires.clone() {
        builder = builder.requires(Requirement(Arc::new(move |source: &CommandSource| {
            // One scope for the source and every call a composed predicate makes of it.
            MODULE
                .get()
                .is_some_and(|module| together(|| call.eval(module, add(Object::Source(source)))))
        })));
    }
    if let Some(target) = spec.executes.clone() {
        builder = builder.executes(CodeCommand(target));
    }
    for child in &spec.children {
        let name = child.name.clone();
        macro_rules! with_suggestions {
            ($node:expr) => {{
                let node = configure($node, child);
                match child.suggests.clone() {
                    Some(target) => node.suggests(CodeSuggestions(target)).into(),
                    None => node.into(),
                }
            }};
        }
        let node: DetachedNode = match child.argument {
            Kind::Literal => configure(literal(name), child).into(),
            Kind::Word => with_suggestions!(argument_node(name, StringArgumentType::SingleWord)),
            Kind::Phrase => {
                with_suggestions!(argument_node(name, StringArgumentType::QuotablePhrase))
            }
            Kind::GreedyPhrase => {
                with_suggestions!(argument_node(name, StringArgumentType::GreedyPhrase))
            }
            Kind::Bool => with_suggestions!(argument_node(name, BoolArgumentType)),
            Kind::Vec3 => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::coordinates::vec3::Vec3ArgumentType::Default
            )),
            Kind::ItemStack => with_suggestions!(argument_node(name, ItemStackArgumentType)),
            Kind::Identifier => with_suggestions!(argument_node(name, IdentifierArgumentType)),
            Kind::Float(min, max) => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::core::float::FloatArgumentType::new(min, max)
            )),
            Kind::BlockState => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::block::BlockArgumentType
            )),
            Kind::IntRange => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::range::IntRangeArgumentType
            )),
            Kind::HexColor => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::hex_color::HexColorArgumentType
            )),
            Kind::TeamColor => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::team_color::TeamColorArgumentType
            )),
            Kind::BlockPos => with_suggestions!(argument_node(
                name,
                pumpkin_core::command::argument_types::coordinates::block_pos::BlockPosArgumentType
            )),
            Kind::Integer(min, max) => {
                with_suggestions!(argument_node(name, IntegerArgumentType::new(min, max)))
            }
            Kind::Entity(kind) => with_suggestions!(argument_node(name, kind)),
            Kind::Mod(argument) => with_suggestions!(argument_node(name, ModArgument(argument))),
            Kind::Dimension => {
                with_suggestions!(argument_node(name, ResourceKeyArgument(DIMENSION_REGISTRY)))
            }
        };
        builder = builder.then(node);
    }
    builder
}

/// A mod's own `ArgumentType`: its `parse` reads the text with the module's `StringReader`.
struct ModArgument(i64);

/// What a mod's argument type read: an object of the module, kept for its life.
struct ModValue(i64);

impl pumpkin_core::command::argument_types::argument_type::ArgumentType<CommandSource> for ModArgument {
    type Item = ModValue;

    fn parse(
        &self,
        reader: &mut pumpkin_core::command::string_reader::StringReader,
    ) -> std::result::Result<ModValue, CommandSyntaxError> {
        static FAILED: LiteralCommandErrorType =
            LiteralCommandErrorType::new("Falló un argumento compilado del mod");
        const PARSE: &str = "(Ljava/lang/Object;Ljava/lang/String;[I)Ljava/lang/Object;";
        let module = MODULE.get().ok_or_else(|| FAILED.create_without_context())?;
        let text = reader.string().to_owned();
        // Java counts UTF-16 units, the engine bytes.
        let start = text[..reader.cursor()].encode_utf16().count() as i32;
        let (outcome, end) = module
            .in_permanent_arena(|| {
                together(|| {
                    let cursor = pumpkin_hybrid_compat::aot::general_runtime::int_array(&[start]);
                    let outcome = module.call(values::HELPERS, "parse", PARSE, &[self.0, string_of(&text), cursor]);
                    let error = match &outcome {
                        Ok((10, word)) => match argument(*word) {
                            Some(Object::SyntaxError(text)) => Some(text),
                            _ => None,
                        },
                        _ => None,
                    };
                    Some((outcome.map(|(status, word)| (status, word, error)), pumpkin_hybrid_compat::aot::general_runtime::read_int_array(cursor)?.first().copied()?))
                })
            })
            .ok()
            .flatten()
            .ok_or_else(|| FAILED.create_without_context())?;
        let mut units = 0;
        let end = text
            .char_indices()
            .find(|(_, c)| {
                let here = units >= end;
                units += c.len_utf16() as i32;
                here
            })
            .map_or(text.len(), |(at, _)| at);
        reader.set_cursor(end);
        match outcome {
            Ok((0, word, _)) => Ok(ModValue(word)),
            Ok((_, _, Some(error))) => {
                Err(CommandSyntaxError::create_without_context(&MOD_ERROR, TextComponent::text(error)))
            }
            Ok((status, ..)) => {
                warn(&format!("un argumento del mod terminó con el estado {status}"));
                Err(FAILED.create_without_context())
            }
            Err(error) => {
                warn(&format!("un argumento del mod: {error}"));
                Err(FAILED.create_without_context())
            }
        }
    }

    // shortcut: the client highlights it as free text; Fabric sends the mod's own parser id.
    fn client_side_parser(&self) -> pumpkin_core::command::argument_types::argument_type::JavaClientArgumentType {
        use pumpkin_core::command::argument_types::argument_type::ArgumentType;
        ArgumentType::<CommandSource>::client_side_parser(&StringArgumentType::GreedyPhrase)
    }
}

/// A command's `Command` lambda, run on the context of the call.
struct CodeCommand(Call);

/// The type of the errors a mod's command throws, which carry the mod's message.
static MOD_ERROR: LiteralCommandErrorType =
    LiteralCommandErrorType::new("Error del comando del mod");

impl CommandExecutor for CodeCommand {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        static FAILED: LiteralCommandErrorType =
            LiteralCommandErrorType::new("Falló el comando compilado del mod");
        let module = MODULE
            .get()
            .ok_or_else(|| FAILED.create_without_context())?;
        // SAFETY: the scope lends the context only for this call and is cleared before it ends.
        let context: &CommandContext<'static> = unsafe { std::mem::transmute(context) };
        // The mod's configuration lives in the call's objects, so the command and a save of
        // what it changed run together, as vanilla's next save would write it.
        // shortcut: vanilla writes it at the next save; keep the level's objects for its life to
        // do the same.
        // A command may change the mod's statics, so it runs in the permanent arena.
        let outcome = module
            .in_permanent_arena(|| {
                together(|| {
                    let words = self.0.words(&[add(Object::Context(context))]);
                    let target = &self.0.target;
                    let outcome = together(|| module.call(&target.0, &target.1, &target.2, &words));
                    if let Some(server) = &context.source.server {
                        save(server, true, false, false);
                    }
                    // A `CommandSyntaxException` the mod threw is the command's error, as
                    // Brigadier reports it: its message, without the input's context.
                    match outcome {
                        Ok((10, word)) => match argument(word) {
                            Some(Object::SyntaxError(text)) => Err(Some(text)),
                            _ => Err(None),
                        },
                        other => report(other, &self.0.target).ok_or(None),
                    }
                })
            })
            .map_err(|_| FAILED.create_without_context())?;
        match outcome {
            Ok(value) => i32::try_from(value).map_err(|_| FAILED.create_without_context()),
            Err(Some(text)) => Err(CommandSyntaxError::create_without_context(
                &MOD_ERROR,
                TextComponent::text(text),
            )),
            Err(None) => Err(FAILED.create_without_context()),
        }
    }
}

/// A `SuggestionProvider` lambda: the matches it adds to the builder.
struct CodeSuggestions(Call);

impl SuggestionProvider for CodeSuggestions {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        let found = Rc::new(RefCell::new((
            builder.remaining_lowercase().to_owned(),
            Vec::new(),
        )));
        if let Some(module) = MODULE.get() {
            // SAFETY: as for the command, the context is lent for this call only.
            let context: &CommandContext<'static> = unsafe { std::mem::transmute(context) };
            let words = self.0.words(&[
                add(Object::Context(context)),
                add(Object::Suggestions(found.clone())),
            ]);
            invoke(module, &self.0.target, &words);
        }
        for text in std::mem::take(&mut found.borrow_mut().1) {
            builder = builder.suggest(text);
        }
        builder.build()
    }
}

/// Vanilla's `SharedSuggestionProvider.matchesSubStr`: the candidate starts with the input at
/// its start or after an underscore.
fn matches_sub_string(input: &str, candidate: &str) -> bool {
    candidate.starts_with(input)
        || candidate
            .match_indices('_')
            .any(|(index, _)| candidate[index + 1..].starts_with(input))
}

/// The source of a command source object.
/// A new list of the module with these words.
fn list_of(words: impl Iterator<Item = i64>) -> Option<i64> {
    let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
    for word in words {
        pumpkin_hybrid_compat::aot::general_runtime::list_push(list, word)?;
    }
    Some(list)
}

pub(super) fn source(object: Option<Object>) -> Option<&'static CommandSource> {
    match object? {
        // SAFETY: the scope holds the source only while the command's call runs.
        Object::Source(source) | Object::Permissions(source) => Some(unsafe { &*source }),
        Object::Context(context) => Some(unsafe { (*context).source.as_ref() }),
        _ => None,
    }
}

/// The slots of Brigadier, a command's source and the mod's messages.
fn serve_command(slot: &HostSlot, receiver: Option<u64>, arguments: &[i64]) -> Option<i64> {
    let this = get(receiver);
    let class = slot.class.rsplit('/').next().unwrap_or_default();
    let name = slot.name.as_str();
    let module = MODULE.get()?;
    let builder = |this: &Option<Object>| match this {
        Some(Object::Builder(node)) => Some(node.clone()),
        _ => None,
    };
    Some(match (class, name) {
        ("CommandsMixin", "get.dispatcher") => add(Object::Dispatcher),
        ("Commands" | "LiteralArgumentBuilder", "literal") => {
            add(Object::Builder(Rc::new(RefCell::new(Node {
                name: read_string(arguments[0])?,
                ..Node::default()
            }))))
        }
        ("StringArgumentType", "word") => add(Object::WordType),
        ("StringArgumentType", "string") => add(Object::PhraseType),
        ("StringArgumentType", "greedyString") => add(Object::GreedyPhraseType),
        ("BoolArgumentType", "bool") => add(Object::BoolType),
        ("Vec3Argument", "vec3") => add(Object::Vec3Type),
        ("ItemArgument", "item") => add(Object::ItemType),
        ("IdentifierArgument" | "ResourceLocationArgument", "id") => add(Object::IdentifierType),
        ("StringRepresentableArgument", "<init>") => {
            constant(Object::Inert, |known| matches!(known, Object::Inert))
        }
        ("CommandBuildContext", "instanceof") => {
            matches!(this, Some(Object::RegistryAccess)).into()
        }
        ("Message", "instanceof") => matches!(this, Some(Object::Text(_))).into(),
        ("ArgumentType", "instanceof") => matches!(
            this,
            Some(
                Object::WordType
                    | Object::PhraseType
                    | Object::GreedyPhraseType
                    | Object::BoolType
                    | Object::Vec3Type
                    | Object::ItemType
                    | Object::IdentifierType
                    | Object::FloatType(..)
                    | Object::BlockStateType
                    | Object::BlockPosType
                    | Object::EntityArgType(_)
                    | Object::IntRangeType
                    | Object::HexColorType
                    | Object::TeamColorType
                    | Object::IntegerType(..)
                    | Object::DimensionType
                    | Object::Inert
            )
        )
        .into(),
        ("Throwable", "instanceof") => matches!(this, Some(Object::SyntaxError(_))).into(),
        ("CommandSyntaxException", "static.BUILT_IN_EXCEPTIONS")
        | ("BuiltInExceptionProvider", _) => {
            constant(Object::Inert, |known| matches!(known, Object::Inert))
        }
        ("FloatArgumentType", "floatArg") => {
            let bound = |at: usize| arguments.get(at).map(|&word| f32::from_bits(word as u32));
            let (min, max) = match slot.descriptor.as_str() {
                "()Lcom/mojang/brigadier/arguments/FloatArgumentType;" => (-f32::MAX, f32::MAX),
                "(F)Lcom/mojang/brigadier/arguments/FloatArgumentType;" => (bound(0)?, f32::MAX),
                _ => (bound(0)?, bound(1)?),
            };
            add(Object::FloatType(min, max))
        }
        ("BlockStateArgument", "block") => add(Object::BlockStateType),
        ("BlockPosArgument", "blockPos") => add(Object::BlockPosType),
        ("EntityArgument", "player") => add(Object::EntityArgType(EntityArgumentType::Player)),
        ("EntityArgument", "players") => add(Object::EntityArgType(EntityArgumentType::Players)),
        ("EntityArgument", "entity") => add(Object::EntityArgType(EntityArgumentType::Entity)),
        ("EntityArgument", "entities") => add(Object::EntityArgType(EntityArgumentType::Entities)),
        ("EntityArgument", "getPlayer") => {
            let Object::Context(context) = argument(arguments[0])? else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            let name = read_string(arguments[1])?;
            add(Object::Player(
                pumpkin_core::command::argument_types::entity::EntityArgumentType::get_player(context, &name).ok()?,
            ))
        }
        ("EntityArgument" | "Vec3Argument" | "ResourceLocationArgument" | "IdentifierArgument" | "ItemArgument",
            "getEntity" | "getEntities" | "getPlayers" | "getVec3" | "getId" | "getItem") => {
            use pumpkin_core::command::argument_types::{coordinates::vec3::Vec3ArgumentType, item::ItemStackArgumentType};
            let Object::Context(context) = argument(arguments[0])? else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            let id = &read_string(arguments[1])?;
            match name {
                "getEntity" => living::word(EntityArgumentType::get_entity(context, id).ok()?.as_ref()),
                "getEntities" => {
                    let found = EntityArgumentType::get_entities(context, id).ok()?;
                    list_of(found.iter().map(|entity| living::word(entity.as_ref())))?
                }
                "getPlayers" => {
                    let found = EntityArgumentType::get_players(context, id).ok()?;
                    list_of(found.into_iter().map(|player| add(Object::Player(player))))?
                }
                "getVec3" => {
                    let at = Vec3ArgumentType::get_coordinates(context, id).ok()?.resolve(&context.source);
                    values::vec3(at.x, at.y, at.z)
                }
                "getId" => add(Object::Identifier(IdentifierArgumentType::get(context, id).ok()?.to_string())),
                _ => add(Object::Stack(Rc::new(RefCell::new(ItemStackArgumentType::get(context, id).ok()?)))),
            }
        }
        // `getArgument(name, EntitySelector.class)`, which the command's source then resolves.
        ("EntitySelector", "findSinglePlayer" | "findPlayers") => {
            let (Object::Selector(selector), source) = (this?, source(argument(arguments[0]))?) else {
                return None;
            };
            // SAFETY: the selector is an argument of the running command.
            let selector = unsafe { &*selector };
            if name == "findPlayers" {
                list_of(selector.find_players(source).ok()?.into_iter().map(|player| add(Object::Player(player))))?
            } else {
                add(Object::Player(selector.find_single_player(source).ok()?))
            }
        }
        ("EntitySelector", "instanceof") => matches!(this, Some(Object::Selector(_))).into(),
        ("ItemInput", "createItemStack") => {
            let count = u8::try_from(arguments[0]).ok()?;
            items::with_stack(&this?, |stack| {
                add(Object::Stack(Rc::new(RefCell::new(ItemStack { item_count: count, ..stack.clone() }))))
            })?
        }
        ("CommandSourceStack", "getServer") => add(Object::Server(source(this)?.server.clone()?)),
        ("CommandSourceStack", "static.ERROR_NOT_PLAYER") => {
            const MESSAGE: &str = "A player is required to run this command here";
            constant(
                Object::SimpleExceptionType(MESSAGE.to_owned()),
                |known| matches!(known, Object::SimpleExceptionType(other) if other == MESSAGE),
            )
        }
        ("RangeArgument$Ints", "<init>") => add(Object::IntRangeType),
        ("HexColorArgument", "hexColor") => add(Object::HexColorType),
        ("TeamColorArgument", "teamColor") => add(Object::TeamColorType),
        ("Commands" | "RequiredArgumentBuilder", "argument") => {
            let kind = match argument(arguments[1]) {
                Some(Object::WordType) => Kind::Word,
                Some(Object::PhraseType) => Kind::Phrase,
                Some(Object::GreedyPhraseType) => Kind::GreedyPhrase,
                Some(Object::BoolType) => Kind::Bool,
                Some(Object::Vec3Type) => Kind::Vec3,
                Some(Object::ItemType) => Kind::ItemStack,
                Some(Object::IdentifierType) => Kind::Identifier,
                Some(Object::FloatType(min, max)) => Kind::Float(min, max),
                Some(Object::BlockStateType) => Kind::BlockState,
                Some(Object::BlockPosType) => Kind::BlockPos,
                Some(Object::EntityArgType(kind)) => Kind::Entity(kind),
                Some(Object::IntRangeType) => Kind::IntRange,
                Some(Object::HexColorType) => Kind::HexColor,
                Some(Object::TeamColorType) => Kind::TeamColor,
                Some(Object::IntegerType(min, max)) => Kind::Integer(min, max),
                Some(Object::DimensionType) => Kind::Dimension,
                // shortcut: `StringRepresentableArgument` subclasses are quotable phrases.
                Some(Object::Inert | Object::Hosted(_)) => Kind::Phrase,
                None if arguments[1] != 0 => {
                    if module.compiles("net/minecraft/world/entity/Entity") {
                        pumpkin_hybrid_compat::aot::general_runtime::retain();
                        Kind::Mod(arguments[1])
                    } else {
                        Kind::Phrase
                    }
                }
                _ => return None,
            };
            add(Object::Builder(Rc::new(RefCell::new(Node {
                name: read_string(arguments[0])?,
                argument: kind,
                ..Node::default()
            }))))
        }
        ("IntegerArgumentType", "integer") => {
            let (min, max) = match slot.descriptor.as_str() {
                "()Lcom/mojang/brigadier/arguments/IntegerArgumentType;" => (i32::MIN, i32::MAX),
                "(I)Lcom/mojang/brigadier/arguments/IntegerArgumentType;" => {
                    (arguments[0] as i32, i32::MAX)
                }
                _ => (arguments[0] as i32, arguments[1] as i32),
            };
            add(Object::IntegerType(min, max))
        }
        ("DimensionArgument", "dimension") => add(Object::DimensionType),
        ("IntegerArgumentType", "getInteger") => {
            let Object::Context(context) = argument(arguments[0])? else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            i64::from(IntegerArgumentType::get(context, &read_string(arguments[1])?).ok()?)
        }
        // shortcut: an unknown dimension fails the command instead of throwing vanilla's
        // `argument.dimension.invalid` into the mod's code.
        ("DimensionArgument", "getDimension") => {
            let Object::Context(context) = argument(arguments[0])? else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            let key = ResourceKeyArgument::get_registry_key(
                context,
                &read_string(arguments[1])?,
                DIMENSION_REGISTRY,
                &INVALID_DIMENSION,
            )
            .ok()?;
            let name = key.identifier.to_string();
            let world = context
                .server()
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == name)
                .cloned()?;
            add(Object::World(world))
        }
        ("ResourceKey", "identifier") => match this? {
            Object::Key(id) => add(Object::Identifier(id)),
            _ => return None,
        },
        ("Identifier", "toString") => match this? {
            Object::Identifier(id) => string(&id),
            _ => return None,
        },
        (
            "CommonLifecycleEvents" | "ServerLifecycleEvents" | "ServerLevelEvents"
            | "ServerChunkEvents" | "ServerPlayerEvents" | "ServerTickEvents"
            | "AttackBlockCallback" | "AttackEntityCallback" | "UseBlockCallback"
            | "UseEntityCallback" | "ServerPlayConnectionEvents" | "EntitySleepEvents"
            | "ServerEntityWorldChangeEvents" | "ServerLivingEntityEvents" | "LootTableEvents",
            _,
        ) if name.starts_with("static.") =>
        {
            let event = match (class, name) {
                ("CommonLifecycleEvents", "static.TAGS_LOADED") => Lifecycle::TagsLoaded,
                ("ServerLifecycleEvents", "static.SERVER_STARTING") => Lifecycle::ServerStarting,
                ("ServerLifecycleEvents", "static.SERVER_STARTED") => Lifecycle::ServerStarted,
                ("ServerLifecycleEvents", "static.SERVER_STOPPING") => Lifecycle::ServerStopping,
                ("ServerLifecycleEvents", "static.SERVER_STOPPED") => Lifecycle::ServerStopped,
                ("ServerLevelEvents", "static.LOAD") => Lifecycle::LevelLoad,
                ("ServerLevelEvents", "static.UNLOAD") => Lifecycle::LevelUnload,
                ("ServerChunkEvents", "static.CHUNK_LOAD") => Lifecycle::ChunkLoad,
                ("ServerChunkEvents", "static.CHUNK_UNLOAD") => Lifecycle::ChunkUnload,
                ("ServerPlayerEvents", "static.JOIN") => Lifecycle::PlayerJoin,
                ("ServerTickEvents", "static.START_LEVEL_TICK") => Lifecycle::LevelTickStart,
                ("AttackBlockCallback", "static.EVENT") => Lifecycle::AttackBlock,
                ("AttackEntityCallback", "static.EVENT") => Lifecycle::AttackEntity,
                ("UseBlockCallback", "static.EVENT") => Lifecycle::UseBlock,
                ("ServerTickEvents", "static.START_SERVER_TICK") => Lifecycle::ServerTickStart,
                ("ServerTickEvents", "static.END_SERVER_TICK") => Lifecycle::ServerTickEnd,
                ("ServerLifecycleEvents", "static.SYNC_DATA_PACK_CONTENTS") => Lifecycle::DataPackSync,
                ("UseEntityCallback", "static.EVENT") => Lifecycle::UseEntity,
                ("ServerPlayConnectionEvents", "static.JOIN") => Lifecycle::ConnectionJoin,
                ("ServerPlayConnectionEvents", "static.DISCONNECT") => Lifecycle::ConnectionDisconnect,
                ("EntitySleepEvents", "static.STOP_SLEEPING") => Lifecycle::StopSleeping,
                ("ServerEntityWorldChangeEvents", "static.AFTER_PLAYER_CHANGE_WORLD") => Lifecycle::ChangeWorld,
                ("ServerLivingEntityEvents", "static.ALLOW_DEATH") => Lifecycle::AllowDeath,
                ("ServerPlayerEvents", "static.AFTER_RESPAWN") => Lifecycle::AfterRespawn,
                ("LootTableEvents", "static.MODIFY") => Lifecycle::LootModify,
                _ => return None,
            };
            constant(Object::LifecycleEvent(event), |known| {
                matches!(known, Object::LifecycleEvent(other) if *other == event)
            })
        }
        ("Event", "register") if matches!(this, Some(Object::LifecycleEvent(_))) => {
            let Some(Object::LifecycleEvent(event)) = this else {
                return None;
            };
            // The lambda object itself, which `fire` runs with its captured values.
            if arguments[0] == 0
                || pumpkin_hybrid_compat::aot::general_runtime::handle_of(arguments[0]).is_some()
            {
                return None;
            }
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            LIFECYCLE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((event, arguments[0]));
            0
        }
        ("CommandRegistrationCallback", "static.EVENT") => {
            constant(Object::CommandEvent, |known| {
                matches!(known, Object::CommandEvent)
            })
        }
        ("Event", "register") => match this? {
            Object::CommandEvent => {
                if arguments[0] == 0
                    || pumpkin_hybrid_compat::aot::general_runtime::handle_of(arguments[0])
                        .is_some()
                {
                    return None;
                }
                pumpkin_hybrid_compat::aot::general_runtime::retain();
                COMMAND_CALLBACKS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(arguments[0]);
                0
            }
            _ => return None,
        },
        ("DynamicCommandExceptionType", "create") => match this? {
            Object::ExceptionType(Some(target)) => {
                let message = invoke(module, &target, &[arguments[0]])?;
                add(Object::SyntaxError(texts::plain(&texts::read(message)?.0)))
            }
            _ => return None,
        },
        (
            "LiteralArgumentBuilder" | "RequiredArgumentBuilder" | "ArgumentBuilder",
            "instanceof",
        ) => matches!(this, Some(Object::Builder(_))).into(),
        (
            "LiteralArgumentBuilder" | "RequiredArgumentBuilder" | "ArgumentBuilder",
            "getRequirement",
        ) => builder(&this)?.borrow().requires_word.unwrap_or(0),
        (
            "LiteralArgumentBuilder" | "RequiredArgumentBuilder" | "ArgumentBuilder",
            "forward",
        ) => wrap(receiver?),
        (
            "LiteralArgumentBuilder" | "RequiredArgumentBuilder" | "ArgumentBuilder",
            "requires" | "executes" | "suggests",
        ) => {
            let node = builder(&this)?;
            if arguments[0] == 0 {
                return Some(wrap(receiver?));
            }
            if name == "requires" {
                if let Some(Object::PermissionPredicate(level)) = argument(arguments[0]) {
                    node.borrow_mut().level = Some(level);
                    return Some(wrap(receiver?));
                }
                let req = RequirementCall::of(module, arguments[0])?;
                pumpkin_hybrid_compat::aot::general_runtime::retain();
                let mut node = node.borrow_mut();
                node.requires = Some(req);
                node.requires_word = Some(arguments[0]);
                return Some(wrap(receiver?));
            }
            let target = Call::of(module, arguments[0])?;
            let mut node = node.borrow_mut();
            match name {
                "executes" => {
                    pumpkin_hybrid_compat::aot::general_runtime::retain();
                    node.executes = Some(target);
                    node.executes_word = Some(arguments[0]);
                }
                _ => node.suggests = Some(target),
            }
            wrap(receiver?)
        }
        ("LiteralArgumentBuilder" | "RequiredArgumentBuilder" | "ArgumentBuilder", "then") => {
            let node = builder(&this)?;
            let child = match argument(arguments[0]) {
                Some(Object::Builder(child) | Object::CommandNode(child)) => child,
                _ => return None,
            };
            node.borrow_mut().children.push(child);
            wrap(receiver?)
        }
        ("CommandDispatcher", "register") => {
            let node = builder(&argument(arguments[0]))?;
            REGISTERED.with(|registered| registered.borrow_mut().push(Spec::of(&node.borrow())));
            add(Object::CommandNode(node))
        }
        ("CommandNode" | "LiteralCommandNode", "getRequirement") => match this? {
            Object::CommandNode(node) => node.borrow().requires_word.unwrap_or(0),
            _ => return None,
        },
        ("CommandNode" | "LiteralCommandNode", "getRedirect" | "getRedirectModifier" | "isFork") => {
            0
        }
        ("CommandNode" | "LiteralCommandNode", "getCommand") => match this? {
            Object::CommandNode(node) => node.borrow().executes_word.unwrap_or(0),
            _ => return None,
        },
        ("CommandNode" | "LiteralCommandNode", "getChildren") => match this? {
            Object::CommandNode(node) => {
                let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
                for child in &node.borrow().children {
                    if pumpkin_hybrid_compat::aot::general_runtime::list_push(
                        list,
                        add(Object::CommandNode(child.clone())),
                    )
                    .is_none()
                    {
                        return None;
                    }
                }
                list
            }
            _ => return None,
        },
        ("CommandNode" | "LiteralCommandNode", "instanceof") => {
            matches!(this, Some(Object::CommandNode(_))).into()
        }
        ("DynamicCommandExceptionType", "<init>") => {
            let target = module.lambda_target(arguments[0]);
            constant(
                Object::ExceptionType(target.clone()),
                |known| matches!(known, Object::ExceptionType(other) if *other == target),
            )
        }
        ("Dynamic2CommandExceptionType" | "Dynamic3CommandExceptionType", "<init>") => constant(
            Object::ExceptionType(None),
            |known| matches!(known, Object::ExceptionType(None)),
        ),
        ("SimpleCommandExceptionType", "<init>") => {
            let message = match argument(arguments[0]) {
                Some(Object::Text(message)) => texts::plain(&message.borrow().0),
                _ => String::new(),
            };
            constant(
                Object::SimpleExceptionType(message.clone()),
                |known| matches!(known, Object::SimpleExceptionType(other) if *other == message),
            )
        }
        ("BlockPosArgument", "static.ERROR_NOT_LOADED") => constant(
            Object::SimpleExceptionType("That position is not loaded".to_owned()),
            |known| matches!(known, Object::SimpleExceptionType(msg) if msg == "That position is not loaded"),
        ),
        ("SimpleCommandExceptionType", "toString") => match this? {
            Object::SimpleExceptionType(ref message) => string(message),
            _ => return None,
        },
        ("SimpleCommandExceptionType", "create" | "createWithContext") => match this? {
            Object::SimpleExceptionType(message) => add(Object::SyntaxError(message)),
            _ => return None,
        },
        ("CommandContext", "getSource") => add(Object::Source(source(this)?)),
        // `getArgument(name, Class)` by the parsed value's own type, as brigadier's cast.
        ("CommandContext", "getArgument") => {
            let Some(Object::Context(context)) = this else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            let name = read_string(arguments[0])?;
            if let Ok(value) = context.get_argument::<i32>(&name) {
                integer(*value)
            } else if let Ok(value) = context.get_argument::<ModValue>(&name) {
                value.0
            } else if let Ok(value) = context.get_argument::<pumpkin_core::command::argument_types::entity_selector::EntitySelector>(&name) {
                add(Object::Selector(value))
            } else {
                string(context.get_argument::<String>(&name).ok()?)
            }
        }
        ("CommandSourceStack", "instanceof") => matches!(this, Some(Object::Source(_))).into(),
        ("StringArgumentType", "getString") => {
            let Some(Object::Context(context)) = argument(arguments[0]) else {
                return None;
            };
            // SAFETY: the context is the running command's.
            let context = unsafe { &*context };
            string(StringArgumentType::get(context, &read_string(arguments[1])?).ok()?)
        }
        // Vanilla's console source is in the overworld.
        ("CommandSourceStack", "getLevel") => {
            let source = source(this)?;
            let world = source.world.clone().or_else(|| {
                source
                    .server
                    .as_ref()?
                    .worlds
                    .load()
                    .iter()
                    .find(|world| world.dimension.minecraft_name == "minecraft:overworld")
                    .cloned()
            })?;
            add(Object::World(world))
        }
        // `sendSuccess(supplier, allowLogging)`: the supplier runs only when someone reads it.
        ("CommandSourceStack", "sendSuccess") => {
            let source = source(this)?;
            if !source.silent {
                let (status, word) = module.run_lambda(arguments[0], &[])?.ok()?;
                let text = (status == 0).then(|| texts::read(word)).flatten()?;
                source.send_feedback(text, arguments[1] != 0);
            }
            0
        }
        // 1.21.1's: the console has every level.
        ("CommandSourceStack", "hasPermission") => source(this)?
            .player_or_none()
            .is_none_or(|player| i64::from(player.permission_lvl.load() as u8) >= arguments[0])
            .into(),
        ("CommandSourceStack", "getPlayer" | "getPlayerOrException" | "getEntity") => {
            let source = source(this)?;
            let player = source.player_or_none().and_then(|player| player.world().get_player_by_uuid(player.gameprofile.id));
            match (player, &source.entity) {
                (Some(player), _) => add(Object::Player(player)),
                (None, Some(entity)) if name == "getEntity" => add(Object::Entity(entity.clone())),
                // The exception of a command run without a player.
                _ if name == "getPlayerOrException" => return None,
                _ => 0,
            }
        }
        ("CommandSourceStack", "getPosition") => {
            let at = source(this)?.position;
            add(Object::Vec3(at.x, at.y, at.z))
        }
        ("CommandSourceStack", "sendSystemMessage" | "sendFailure") => {
            let text = texts::read(arguments[0])?;
            let source = source(this)?;
            if name == "sendFailure" {
                source.send_error(text);
            } else {
                source.send_message(text);
            }
            0
        }
        ("CommandSourceStack", "permissions") => add(Object::Permissions(source(this)?)),
        // `Commands.LEVEL_*`, vanilla's permission checks by level, and `hasPermission(check)`.
        ("Commands", _) if name.starts_with("static.LEVEL_") => {
            let level = match name {
                "static.LEVEL_ALL" => 0,
                "static.LEVEL_MODERATORS" => 1,
                "static.LEVEL_GAMEMASTERS" => 2,
                "static.LEVEL_ADMINS" => 3,
                "static.LEVEL_OWNERS" => 4,
                _ => return None,
            };
            constant(Object::PermissionCheck(level), |known| matches!(known, Object::PermissionCheck(other) if *other == level))
        }
        ("Commands", "hasPermission") => match argument(arguments[0])? {
            Object::PermissionCheck(level) => constant(Object::PermissionPredicate(level), |known| {
                matches!(known, Object::PermissionPredicate(other) if *other == level)
            }),
            _ => return None,
        },
        ("Permissions", _) if name.starts_with("static.COMMANDS_") => {
            add(Object::Permission(match name {
                "static.COMMANDS_MODERATOR" => 1,
                "static.COMMANDS_GAMEMASTER" => 2,
                "static.COMMANDS_ADMIN" => 3,
                "static.COMMANDS_OWNER" => 4,
                _ => return None,
            }))
        }
        // Vanilla's `LevelBasedPermissionSet`: the console has every level.
        ("PermissionSet", "hasPermission") => {
            let Object::Permission(level) = argument(arguments[0])? else {
                return None;
            };
            let source = source(this)?;
            source
                .player_or_none()
                .is_none_or(|player| player.permission_lvl.load() as u8 >= level)
                .into()
        }
        ("SharedSuggestionProvider", "suggest")
            if slot.descriptor.starts_with("([Ljava/lang/String;") =>
        {
            let Object::Suggestions(found) = argument(arguments[1])? else {
                return None;
            };
            let candidates = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[0])?;
            let mut found = found.borrow_mut();
            for word in candidates {
                let text = read_string(word)?;
                if matches_sub_string(&found.0, &text.to_lowercase()) {
                    found.1.push(text);
                }
            }
            add(Object::Future)
        }
        _ => return None,
    })
}

/// The mod ids Fabric Loader would load for `mods/`.
fn loaded_mods() -> &'static std::collections::BTreeSet<String> {
    static MODS: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    MODS.get_or_init(|| {
        std::env::current_dir()
            .map(|dir| pumpkin_hybrid_compat::jar_reader::fabric_mod_ids(&dir.join("mods")))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block a mod registered is read back from its handle, as vanilla's.
    #[test]
    fn a_registered_block_has_a_handle() {
        let registered = Block::register_dynamic(pumpkin_data::block_registry::BlockRegistration {
            key: "handles:block".to_owned(),
            properties: Vec::new(),
            default_state: Vec::new(),
            hardness: 1.0,
            blast_resistance: 1.0,
            requires_correct_tool: false,
            sound_type: "stone".to_owned(),
            luminance: 0,
            can_occlude: true,
            replaceable: false,
            map_color: 0,
            collision_shape: pumpkin_data::block_registry::ShapeDefinition::FullCube,
            selection_shape: pumpkin_data::block_registry::ShapeDefinition::FullCube,
            connect_rules: Vec::new(),
            drops: pumpkin_data::block_registry::BlockDrops::SelfItem,
            tags: Vec::new(),
        })
        .unwrap();
        for block in [&Block::STONE, registered] {
            let handle = coded(&Object::Block(block)).unwrap() - pumpkin_hybrid_compat::aot::general_runtime::CODED;
            assert!(matches!(decoded(handle), Some(Object::Block(read)) if read.id == block.id), "{}", block.name);
        }
    }

    #[test]
    fn values_are_equal_by_what_they_name() {
        let id = |id: &str| Object::Identifier(id.to_owned());
        let key = Object::ResourceKey("a:b".to_owned());
        assert!(same_value(&id("a:b"), Some(&id("a:b"))) && !same_value(&id("a:b"), Some(&id("a:c"))));
        assert!(!same_value(&id("a:b"), Some(&key)) && !same_value(&id("a:b"), None));
        assert!(same_value(&key, Some(&Object::Key("a:b".to_owned()))));
        assert!(same_value(&Object::Pos(1, 2, 3), Some(&Object::Pos(1, 2, 3))) && !same_value(&Object::Pos(1, 2, 3), Some(&Object::Pos(3, 2, 1))));
        assert!(!same_value(&Object::Inert, Some(&Object::Inert)));
    }

    #[test]
    fn a_tag_answer_is_kept_for_its_own_question() {
        let [stone, water] = [Object::State(1), Object::FluidState(&pumpkin_data::fluid::Fluid::WATER)].map(|of| coded(&of).unwrap());
        let tag = |id: &str| {
            let mut constants = CONSTANTS.lock().unwrap_or_else(PoisonError::into_inner);
            CONSTANT + constants.push(Object::Tag("minecraft:block", id.to_owned())) as u64
        };
        let (one, other) = (tag("a:one"), tag("a:other"));
        let asked = |of, tag| TagAnswer::of(of, tag).unwrap();
        // Before the server starts its tags may still change.
        TAGS_SETTLED.store(false, std::sync::atomic::Ordering::Relaxed);
        asked(stone, one).keep(true);
        assert_eq!(asked(stone, one).known(), None);
        TAGS_SETTLED.store(true, std::sync::atomic::Ordering::Relaxed);
        asked(stone, one).keep(true);
        assert_eq!(asked(stone, one).known(), Some(true));
        asked(water, one).keep(false);
        assert_eq!(asked(water, one).known(), Some(false));
        assert_eq!(asked(stone, other).known(), None);
        // A run's own constant may give its place to another; a block is no tag.
        assert!(TagAnswer::of(stone, stone).is_none() && TagAnswer::of(one, one).is_none());
        TAGS_SETTLED.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn a_player_that_left_keeps_its_uuid() {
        let id = uuid::Uuid::from_u128(7);
        assert_eq!(uuid_of(&Object::Left(id, 3)), Some(id));
        assert_eq!(uuid_of(&Object::Inert), None);
    }

    #[test]
    fn what_a_run_gives_back_is_used_again() {
        let mut constants = Constants { all: Vec::new(), free: Vec::new() };
        let from_before = constants.push(Object::LevelRandom);
        RUN.set(7);
        let [first, kept, shared, third] = [(); 4].map(|()| constants.push(Object::RegistryAccess));
        // Another thread, in no run, asks for one meanwhile.
        RUN.set(0);
        assert!(constants.found(shared, |known| matches!(known, Object::RegistryAccess)));
        RUN.set(7);
        constants.give_back(|at| at == kept);
        for (at, stays) in [(from_before, true), (first, false), (kept, true), (shared, true), (third, false)] {
            assert_eq!(!matches!(constants.all[at].0, Object::Inert), stays, "{at}");
        }
        // A free place is not the inert object somebody asks for: another takes it later.
        assert!(!constants.found(first, |known| matches!(known, Object::Inert)));
        // The next run takes those two places and gives back only its own.
        RUN.set(8);
        let mut again = [constants.push(Object::Loader), constants.push(Object::Loader)];
        again.sort_unstable();
        assert_eq!(again, [first, third]);
        constants.give_back(|_| false);
        assert!(matches!(constants.all[kept].0, Object::RegistryAccess));
        assert_eq!((constants.all.len(), constants.free.len()), (5, 2));
        RUN.set(0);
    }

    #[test]
    fn a_coded_handle_reads_back_as_its_object() {
        use pumpkin_data::fluid::Fluid;
        let back = |object: Object| get(coded(&object)).expect("codificado");
        assert!(matches!(back(Object::State(1)), Object::State(1)));
        assert!(matches!(back(Object::Block(&Block::OAK_FENCE_GATE)), Object::Block(block) if block.id == Block::OAK_FENCE_GATE.id));
        assert!(matches!(back(Object::Fluid(&Fluid::LAVA)), Object::Fluid(fluid) if fluid.id == Fluid::LAVA.id));
        assert!(matches!(back(Object::FluidState(&Fluid::EMPTY)), Object::FluidState(fluid) if fluid.id == Fluid::EMPTY.id));
        assert!(matches!(back(Object::BiomeHolder(3)), Object::BiomeHolder(3)));
        assert_eq!(coded(&Object::Loader), None);
        assert!(coded(&Object::BiomeHolder(u8::MAX)).unwrap() < pumpkin_hybrid_compat::aot::general_runtime::CODED + pumpkin_hybrid_compat::aot::general_runtime::CODED_COUNT as u64);
    }

    #[test]
    fn a_vanilla_block_is_of_its_classes() {
        let is = |class: &str| {
            let slot = HostSlot {
                class: format!("net/minecraft/world/level/{class}"),
                name: "instanceof".to_owned(),
                descriptor: "()Z".to_owned(),
            };
            let known = Known::new(Box::leak(Box::new(slot)));
            hot(&known, known.hot, Some(&Object::Block(&Block::OAK_FENCE_GATE)), &[])
        };
        assert_eq!(is("block/FenceGateBlock"), Some(1));
        assert_eq!(is("block/state/BlockBehaviour"), Some(1));
        assert_eq!(is("block/Block"), Some(1));
        assert_eq!(is("block/DoorBlock"), Some(0));
        assert_eq!(is("ItemLike"), None);
    }
}
