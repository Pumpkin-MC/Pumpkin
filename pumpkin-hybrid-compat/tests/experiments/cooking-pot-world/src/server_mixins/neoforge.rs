//! NeoForge's event bus for the NeoForge mods the module compiled: each mod's bus, which its
//! `@Mod` constructor gets, and `NeoForge.EVENT_BUS`, the game's. A listener comes from
//! `addListener` (a lambda, whose target's last parameter names the event, or the event's
//! class) or from `register` of a class (its static `@SubscribeEvent` methods) or of an object
//! (its instance ones). An event runs its listeners by priority, `HIGHEST` first, and in
//! registration order within one, as NeoForge's bus does; once one cancels it, only those that
//! `receiveCanceled` still run. The host posts the events at the points Pumpkin has for them:
//! its plugin events for ticks, players and broken blocks, and the neighbour-update hook.

use super::{MODULE, Object, add, argument, constant, reclaimable, together, warn};
use pumpkin_core::{entity::player::Player, server::Server, world::World};
use pumpkin_data::BlockDirection;
use pumpkin_hybrid_compat::aot::{
    EVENT_PRIORITIES, NEOFORGE_RUNNER_DESCRIPTOR, Subscriber,
    general_runtime::{GeneralModule, array_list, list_push, retain, string},
};
use pumpkin_util::math::position::BlockPos;
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) const COMMON_SETUP: &str = "net/neoforged/fml/event/lifecycle/FMLCommonSetupEvent";
pub(super) const LOAD_COMPLETE: &str = "net/neoforged/fml/event/lifecycle/FMLLoadCompleteEvent";
pub(super) const SERVER_ABOUT_TO_START: &str =
    "net/neoforged/neoforge/event/server/ServerAboutToStartEvent";
pub(super) const SERVER_STARTING: &str = "net/neoforged/neoforge/event/server/ServerStartingEvent";
pub(super) const SERVER_STARTED: &str = "net/neoforged/neoforge/event/server/ServerStartedEvent";
pub(super) const SERVER_STOPPING: &str = "net/neoforged/neoforge/event/server/ServerStoppingEvent";
pub(super) const SERVER_STOPPED: &str = "net/neoforged/neoforge/event/server/ServerStoppedEvent";
pub(super) const REGISTER_COMMANDS: &str = "net/neoforged/neoforge/event/RegisterCommandsEvent";
pub(super) const LEVEL_LOAD: &str = "net/neoforged/neoforge/event/level/LevelEvent$Load";
pub(super) const LEVEL_UNLOAD: &str = "net/neoforged/neoforge/event/level/LevelEvent$Unload";
const SERVER_TICK_PRE: &str = "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre";
const SERVER_TICK_POST: &str = "net/neoforged/neoforge/event/tick/ServerTickEvent$Post";
const LEVEL_TICK_PRE: &str = "net/neoforged/neoforge/event/tick/LevelTickEvent$Pre";
const LEVEL_TICK_POST: &str = "net/neoforged/neoforge/event/tick/LevelTickEvent$Post";
const ENTITY_JOIN: &str = "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent";
const LOGGED_IN: &str =
    "net/neoforged/neoforge/event/entity/player/PlayerEvent$PlayerLoggedInEvent";
const LOGGED_OUT: &str =
    "net/neoforged/neoforge/event/entity/player/PlayerEvent$PlayerLoggedOutEvent";
const RESPAWN: &str = "net/neoforged/neoforge/event/entity/player/PlayerEvent$PlayerRespawnEvent";
const BREAK_BLOCK: &str = "net/neoforged/neoforge/event/level/block/BreakBlockEvent";
const NEIGHBOR_NOTIFY: &str = "net/neoforged/neoforge/event/level/BlockEvent$NeighborNotifyEvent";

/// A NeoForge event the host posts: its class and what its getters answer.
#[derive(Clone)]
pub(super) enum Event {
    /// A mod lifecycle event, which has nothing the mods here read.
    Lifecycle(&'static str),
    /// A server lifecycle or tick event: `getServer()`.
    Server(&'static str, Arc<Server>),
    /// `RegisterCommandsEvent`: `getDispatcher()`.
    RegisterCommands,
    /// A level's `LevelEvent` or `LevelTickEvent`: `getLevel()`.
    Level(&'static str, Arc<World>),
    /// A player's login or logout: `getEntity()`.
    Player(&'static str, Arc<Player>),
    /// `PlayerRespawnEvent`: `getEntity()` and `isEndConquered()`.
    Respawn(Arc<Player>, bool),
    /// `EntityJoinLevelEvent` of a player: `getEntity()`, `getLevel()`, `loadedFromDisk()`.
    PlayerJoin(Arc<Player>),
    /// `EntityJoinLevelEvent` of another entity, from the engine's hook as it joins its level.
    // shortcut: `loadedFromDisk()` is false; upgrade when a mod tells loaded entities apart.
    EntityJoin(Arc<World>, Arc<dyn pumpkin_core::entity::EntityBase>),
    /// A `BlockEvent`: `getLevel()`, `getPos()`, `getState()`, and `getPlayer()` of a broken
    /// block or `getNotifiedSides()`, as a mask by `BlockDirection` index, of a notification.
    Block {
        class: &'static str,
        /// A mod's own subclass of `class`, as FallingTree's `BreakBlockEvent`.
        subclass: Option<Arc<str>>,
        world: Arc<World>,
        pos: BlockPos,
        state: pumpkin_data::RawBlockStateId,
        player: Option<Arc<Player>>,
        sides: u8,
    },
}

impl Event {
    fn class(&self) -> &'static str {
        match self {
            Self::Lifecycle(class)
            | Self::Server(class, _)
            | Self::Level(class, _)
            | Self::Player(class, _)
            | Self::Block { class, .. } => class,
            Self::RegisterCommands => REGISTER_COMMANDS,
            Self::Respawn(..) => RESPAWN,
            Self::PlayerJoin(_) | Self::EntityJoin(..) => ENTITY_JOIN,
        }
    }

    /// The simple names of the event's superclasses and interfaces.
    fn supertypes(&self) -> &'static [&'static str] {
        match self.class() {
            LEVEL_LOAD | LEVEL_UNLOAD => &["LevelEvent"],
            SERVER_TICK_PRE | SERVER_TICK_POST => &["ServerTickEvent"],
            LEVEL_TICK_PRE | LEVEL_TICK_POST => &["LevelTickEvent"],
            ENTITY_JOIN => &["EntityEvent", "ICancellableEvent"],
            LOGGED_IN | LOGGED_OUT | RESPAWN => &["PlayerEvent", "LivingEvent", "EntityEvent"],
            BREAK_BLOCK | NEIGHBOR_NOTIFY => &["BlockEvent", "ICancellableEvent"],
            _ => &[],
        }
    }

    /// Whether a listener for `listened` gets the event: one for its class, or for the class
    /// a mod's subclass extends.
    fn reaches(&self, listened: &str) -> bool {
        listened == self.class()
            || forge_name(self.class()).is_some_and(|forge| forge == listened)
            || matches!(self, Self::Block { subclass: Some(own), .. } if **own == *listened)
    }

    fn cancellable(&self) -> bool {
        self.supertypes().contains(&"ICancellableEvent")
    }

    fn level(&self) -> Option<&Arc<World>> {
        match self {
            Self::Level(_, world) | Self::Block { world, .. } | Self::EntityJoin(world, _) => {
                Some(world)
            }
            _ => None,
        }
    }
}

/// An event as its listeners see it: the event and whether one cancelled it.
#[derive(Clone)]
pub(super) struct Posted {
    event: Event,
    canceled: Rc<Cell<bool>>,
}

impl Posted {
    /// Whether the event is of the mod's class `class`: its own subclass.
    pub(super) fn is_a(&self, class: &str) -> bool {
        matches!(&self.event, Event::Block { subclass: Some(own), .. } if **own == *class)
    }
}

/// What a listener runs: a lambda of the module, or a `@SubscribeEvent` method, on the object
/// it was registered with when not static.
#[derive(Clone, Copy)]
enum Target {
    Lambda(i64),
    Method {
        subscriber: usize,
        this: Option<i64>,
    },
}

struct Listener {
    /// `None` for the game's bus, else the mod id of the mod's bus.
    bus: Option<usize>,
    event: String,
    priority: usize,
    receive_canceled: bool,
    target: Target,
}

/// Registered listeners, in registration order.
static LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());
/// The `@SubscribeEvent` methods of the installed JARs.
static SUBSCRIBERS: OnceLock<Vec<Subscriber>> = OnceLock::new();
/// The mod ids, whose index is a mod bus's.
static MODS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether NeoForge mods run here.
pub(super) fn installed() -> bool {
    SUBSCRIBERS.get().is_some()
}

/// Whether some listener waits for `event`.
pub(super) fn listens(event: &str) -> bool {
    LISTENERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|listener| listener.event == event || forge_name(event).is_some_and(|forge| listener.event == forge))
}

/// Forge's class of one of the events the host posts, which a Forge mod listens for: the same
/// event under Forge's packages, but for the ticks and the broken block, which Forge names
/// apart.
fn forge_name(class: &str) -> Option<String> {
    let renamed = match class {
        SERVER_TICK_PRE => "net/minecraftforge/event/TickEvent$ServerTickEvent$Pre",
        SERVER_TICK_POST => "net/minecraftforge/event/TickEvent$ServerTickEvent$Post",
        LEVEL_TICK_PRE => "net/minecraftforge/event/TickEvent$LevelTickEvent$Pre",
        LEVEL_TICK_POST => "net/minecraftforge/event/TickEvent$LevelTickEvent$Post",
        BREAK_BLOCK => "net/minecraftforge/event/level/BlockEvent$BreakEvent",
        _ => {
            return class
                .strip_prefix("net/neoforged/neoforge/event/")
                .map(|rest| format!("net/minecraftforge/event/{rest}"))
                .or_else(|| {
                    class
                        .strip_prefix("net/neoforged/fml/")
                        .map(|rest| format!("net/minecraftforge/fml/{rest}"))
                });
        }
    };
    Some(renamed.to_owned())
}

/// The class of the event a listener method takes: its last parameter.
fn event_class(descriptor: &str) -> Option<String> {
    let parameters = descriptor.strip_prefix('(')?.split(')').next()?;
    let last = parameters.strip_suffix(';')?.rsplit(";L").next()?;
    Some(last.trim_start_matches('L').to_owned())
}

/// Constructs the `@Mod` classes of `jars`, in their order, with their mod buses, as FML does
/// before the server starts, then posts `FMLCommonSetupEvent` and `FMLLoadCompleteEvent` on
/// every mod bus.
/// The loader the instance runs its FML mods on.
static FML: OnceLock<pumpkin_hybrid_compat::aot::Fml> = OnceLock::new();

pub(super) fn fml() -> pumpkin_hybrid_compat::aot::Fml {
    FML.get().copied().unwrap_or(pumpkin_hybrid_compat::aot::Fml::NeoForge)
}

pub(super) fn construct(
    module: &Arc<GeneralModule>,
    jars: &[PathBuf],
    fml: pumpkin_hybrid_compat::aot::Fml,
) -> Result<(), String> {
    let _ = FML.set(fml);
    let mut subscribers = Vec::new();
    let mut mods = Vec::new();
    for jar in jars {
        subscribers.extend(
            pumpkin_hybrid_compat::aot::neoforge_subscribers(jar)
                .map_err(|error| error.to_string())?,
        );
        mods.extend(
            pumpkin_hybrid_compat::aot::neoforge_mods(jar, fml)
                .map_err(|error| format!("{}: {error}", jar.display()))?
                .into_iter()
                .map(|found| (jar.clone(), found)),
        );
    }
    SUBSCRIBERS
        .set(subscribers)
        .map_err(|_| "NeoForge ya está instalado")?;
    let runner = pumpkin_hybrid_compat::aot::ENTRY_RUNNER;
    for (jar, found) in &mods {
        if !module.has(&found.class, runner, NEOFORGE_RUNNER_DESCRIPTOR) {
            return Err(format!(
                "{}: @Mod {} sin compilar",
                jar.display(),
                found.class
            ));
        }
        let bus = {
            let mut ids = MODS.lock().unwrap_or_else(PoisonError::into_inner);
            ids.push(found.id.clone());
            ids.len() - 1
        };
        // FML builds the mods before the server's levels; what they keep stays.
        let ran = module.in_permanent_arena(|| {
            // Forge's `FMLJavaModLoadingContext` is the mod's bus group, which it asks for.
            let words = [
                add(Object::NeoBus(Some(bus))),
                add(Object::NeoContainer(found.id.clone())),
                dist(false),
                add(Object::NeoBus(Some(bus))),
            ];
            module.call(&found.class, runner, NEOFORGE_RUNNER_DESCRIPTOR, &words)
        });
        match ran {
            Ok(Ok((0, _))) => {}
            Ok(Ok((status, thrown))) => {
                let class = module.class_of(thrown).map_or("?", |(class, _)| class);
                return Err(format!(
                    "{}: el constructor de @Mod {} falló con el estado {status} ({class})",
                    jar.display(),
                    found.id
                ));
            }
            _ => {
                return Err(format!(
                    "{}: el constructor de @Mod {} falló",
                    jar.display(),
                    found.id
                ));
            }
        }
    }
    // FML's `RegisterEvent`, after the constructors and before the mods' setup.
    if let Some(jar) = jars.first() {
        super::deferred::register_all(module, jar)?;
    }
    let buses = MODS.lock().unwrap_or_else(PoisonError::into_inner).len();
    for event in [COMMON_SETUP, LOAD_COMPLETE] {
        for bus in 0..buses {
            post(Some(bus), &Event::Lifecycle(event), false);
        }
    }
    Ok(())
}

/// Runs the listeners of `event` on `bus` (`None`, the game's), by priority and then in
/// registration order, each in an arena that stays if something it made escaped into the
/// mod's statics; `permanent` runs them all in the permanent arena, as command registration,
/// whose nodes the dispatcher keeps. Whether a listener cancelled it.
pub(super) fn post(bus: Option<usize>, event: &Event, permanent: bool) -> bool {
    let Some(module) = MODULE.get() else {
        return false;
    };
    let listeners = listeners_of(bus, event);
    if listeners.is_empty() {
        return false;
    }
    let subscribers = SUBSCRIBERS.get().map_or(&[][..], Vec::as_slice);
    let posted = Posted {
        event: event.clone(),
        canceled: Rc::new(Cell::new(false)),
    };
    for (_, receive_canceled, target) in listeners {
        if posted.canceled.get() && !receive_canceled {
            continue;
        }
        let run = || {
            together(|| {
                let event_word = add(Object::NeoEvent(posted.clone()));
                match target {
                    Target::Lambda(word) => module.run_lambda(word, &[event_word]),
                    Target::Method { subscriber, this } => {
                        let method = subscribers.get(subscriber)?;
                        let words: Vec<i64> = this.into_iter().chain([event_word]).collect();
                        Some(module.call(&method.class, &method.name, &method.descriptor, &words))
                    }
                }
            })
        };
        let ran = if permanent {
            module.in_permanent_arena(run)
        } else {
            reclaimable(module, run)
        };
        if !matches!(ran, Ok(Some(Ok((0, _))))) {
            // The status (3: arena full, 10: thrown) and what was thrown, when known.
            let detail = match ran {
                Ok(Some(Ok((status, thrown)))) => format!(
                    " con el estado {status} ({})",
                    module.class_of(thrown).map_or("?", |(class, _)| class)
                ),
                _ => String::new(),
            };
            warn(&format!(
                "NeoForge {}: un oyente falló{detail}",
                event.class()
            ));
        }
    }
    posted.canceled.get()
}

/// `ServerTickEvent.Pre` and each level's `LevelTickEvent.Pre` as a tick starts, or each
/// level's `LevelTickEvent.Post` and `ServerTickEvent.Post` as it ends.
// shortcut: Pumpkin ticks its levels between the two plugin events, so every level's `Pre` comes
// before the first level ticks; upgrade if a mod depends on another level's tick in between.
pub(super) fn server_tick(server: &Arc<Server>, start: bool) {
    // The server ticks before it has started; NeoForge's ticks come once it has, each `Post`
    // after its `Pre` (the server may start halfway through a tick).
    if start {
        if !STARTED.load(Ordering::Relaxed) {
            return;
        }
        TICKING.store(true, Ordering::Relaxed);
    } else if !TICKING.load(Ordering::Relaxed) {
        return;
    }
    let levels = |class| {
        if listens(class) {
            for world in server.worlds.load().iter() {
                post(None, &Event::Level(class, world.clone()), false);
            }
        }
    };
    let server_event = |class| {
        if listens(class) {
            post(None, &Event::Server(class, server.clone()), false);
        }
    };
    if start {
        server_event(SERVER_TICK_PRE);
        levels(LEVEL_TICK_PRE);
    } else {
        levels(LEVEL_TICK_POST);
        server_event(SERVER_TICK_POST);
    }
}

/// Whether the server has started: set as `ServerStartedEvent` is posted.
pub(super) static STARTED: AtomicBool = AtomicBool::new(false);
/// Whether a tick's `Pre` was posted, so its `Post` may be.
static TICKING: AtomicBool = AtomicBool::new(false);

/// `LevelEvent.Load` or `Unload` of each of the server's levels.
pub(super) fn levels(server: &Arc<Server>, class: &'static str) {
    for world in server.worlds.load().iter() {
        post(None, &Event::Level(class, world.clone()), false);
    }
}

/// A player's `EntityJoinLevelEvent`, then `PlayerLoggedInEvent`, as the player joined.
// shortcut: a cancelled join is not undone; upgrade when a mod cancels a player's join.
pub(super) fn player_joined(player: &Arc<Player>) {
    post(None, &Event::PlayerJoin(player.clone()), false);
    post(None, &Event::Player(LOGGED_IN, player.clone()), false);
}

/// `Dist.CLIENT` or `DEDICATED_SERVER`: one object each.
fn dist(client: bool) -> i64 {
    constant(Object::NeoDist(client), |known| matches!(known, Object::NeoDist(other) if *other == client))
}

/// `EntityJoinLevelEvent` of an entity other than a player joining `world`, which the engine's
/// hook calls on the thread that adds it: whether it may join.
pub(super) fn entity_joined(world: &World, entity: &Arc<dyn pumpkin_core::entity::EntityBase>) -> bool {
    if !listens(ENTITY_JOIN) || entity.get_player().is_some() {
        return true;
    }
    let Some(world) = world.server.upgrade().and_then(|server| {
        server
            .worlds
            .load()
            .iter()
            .find(|known| std::ptr::eq(known.as_ref(), world))
            .cloned()
    }) else {
        return true;
    };
    !post(None, &Event::EntityJoin(world, entity.clone()), false)
}

/// The respawned player's `EntityJoinLevelEvent`, then `PlayerRespawnEvent`.
pub(super) fn player_respawned(player: &Arc<Player>, end_conquered: bool) {
    post(None, &Event::PlayerJoin(player.clone()), false);
    post(None, &Event::Respawn(player.clone(), end_conquered), false);
}

/// `PlayerLoggedOutEvent`.
pub(super) fn player_left(player: &Arc<Player>) {
    post(None, &Event::Player(LOGGED_OUT, player.clone()), false);
}

/// `BreakBlockEvent` of a block a player breaks, before it goes: whether it was cancelled.
pub(super) fn block_broken(player: &Arc<Player>, pos: BlockPos) -> bool {
    if !listens(BREAK_BLOCK) {
        return false;
    }
    let world = player.world();
    let state = world.get_block_state_id(&pos).as_raw();
    let event = Event::Block {
        class: BREAK_BLOCK,
        subclass: None,
        world,
        pos,
        state,
        player: Some(player.clone()),
        sides: 0,
    };
    post(None, &event, false)
}

/// `NeighborNotifyEvent` as `pos` updates its neighbours, all but `except`.
// shortcut: a cancelled notification still updates the neighbours; upgrade when a mod cancels it.
pub(super) fn neighbors_notified(
    world: &Arc<World>,
    pos: BlockPos,
    except: Option<BlockDirection>,
) {
    if !listens(NEIGHBOR_NOTIFY) {
        return;
    }
    let sides = BlockDirection::all()
        .iter()
        .filter(|side| Some(**side) != except)
        .fold(0u8, |mask, side| mask | 1 << *side as u8);
    let event = Event::Block {
        class: NEIGHBOR_NOTIFY,
        subclass: None,
        world: world.clone(),
        pos,
        state: world.get_block_state_id(&pos).as_raw(),
        player: None,
        sides,
    };
    post(None, &event, false);
}

/// The listeners `event` reaches on `bus`, by priority and then in registration order.
fn listeners_of(bus: Option<usize>, event: &Event) -> Vec<(usize, bool, Target)> {
    // Collected first: a listener may register another, which takes the lock.
    let mut listeners: Vec<(usize, bool, Target)> = LISTENERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|listener| listener.bus == bus && event.reaches(&listener.event))
        .map(|listener| {
            (
                listener.priority,
                listener.receive_canceled,
                listener.target,
            )
        })
        .collect();
    // Stable: registration order stays within a priority.
    listeners.sort_by_key(|(priority, ..)| *priority);
    listeners
}

/// `IEventBus.post(event)` from a mod's code, inside its call: the same object to each
/// listener, in this call and arena.
fn post_from_mod(module: &GeneralModule, bus: Option<usize>, word: i64, posted: &Posted) {
    let subscribers = SUBSCRIBERS.get().map_or(&[][..], Vec::as_slice);
    for (_, receive_canceled, target) in listeners_of(bus, &posted.event) {
        if posted.canceled.get() && !receive_canceled {
            continue;
        }
        let ran = match target {
            Target::Lambda(lambda) => module.run_lambda(lambda, &[word]),
            Target::Method { subscriber, this } => subscribers.get(subscriber).map(|method| {
                let words: Vec<i64> = this.into_iter().chain([word]).collect();
                module.call(&method.class, &method.name, &method.descriptor, &words)
            }),
        };
        if !matches!(ran, Some(Ok((0, _)))) {
            warn(&format!(
                "NeoForge {}: un oyente falló",
                posted.event.class()
            ));
        }
    }
}

fn listen(
    bus: Option<usize>,
    event: String,
    priority: usize,
    receive_canceled: bool,
    target: Target,
) {
    LISTENERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Listener {
            bus,
            event,
            priority,
            receive_canceled,
            target,
        });
}

/// `IEventBus.register(target)`: a class's static `@SubscribeEvent` methods, or an object's
/// instance ones (those of its class and superclasses).
fn register(module: &GeneralModule, bus: Option<usize>, target: i64) -> Option<()> {
    let (class, stands_for) = module.class_of(target)?;
    let (owner, this) = match stands_for {
        Some(named) => (named.to_owned(), None),
        None => (class.to_owned(), Some(target)),
    };
    let subscribers = SUBSCRIBERS.get()?;
    let mut any = false;
    for (index, subscriber) in subscribers.iter().enumerate() {
        if subscriber.class != owner || subscriber.is_static != this.is_none() {
            continue;
        }
        let event = event_class(&subscriber.descriptor)?;
        let target = Target::Method {
            subscriber: index,
            this,
        };
        listen(
            bus,
            event,
            subscriber.priority,
            subscriber.receive_canceled,
            target,
        );
        any = true;
    }
    // NeoForge refuses a registration with no listener.
    any.then_some(())
}

fn posted(this: Option<Object>) -> Option<Posted> {
    match this? {
        Object::NeoEvent(posted) => Some(posted),
        _ => None,
    }
}

/// The host slots of NeoForge's API.
pub(super) fn serve(
    module: &GeneralModule,
    (full, class, name, descriptor): (&str, &str, &str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let priority_of = |word: i64| match argument(word) {
        Some(Object::NeoPriority(priority)) => Some(priority),
        _ => None,
    };
    let answer = match (class, name) {
        // The side: this is the dedicated server, one constant each, as Java's enum.
        // NeoForge's `FMLEnvironment.getDist()` and Forge's `FMLEnvironment.dist`.
        ("FMLEnvironment", "getDist" | "static.dist") | ("Dist", "static.DEDICATED_SERVER") => Some(dist(false)),
        ("Dist", "static.CLIENT") => Some(dist(true)),
        ("Dist", "isClient" | "isDedicatedServer") => match this? {
            Object::NeoDist(client) => Some(i64::from(client == (name == "isClient"))),
            _ => None,
        },
        ("Dist", "equals") => match (this?, argument(arguments[0])) {
            (Object::NeoDist(a), Some(Object::NeoDist(b))) => Some(i64::from(a == b)),
            (Object::NeoDist(_), _) => Some(0),
            _ => None,
        },
        ("Dist", "instanceof") => Some(i64::from(matches!(this?, Object::NeoDist(_)))),
        // FML's loading context, whose extension points are the client's config screens: a
        // dedicated server keeps them and never calls their suppliers.
        ("ModLoadingContext", "get") => Some(constant(Object::Inert, |known| {
            matches!(known, Object::Inert)
        })),
        ("ModLoadingContext", "registerExtensionPoint") => Some(0),
        ("NeoForge", "static.EVENT_BUS") => Some(constant(Object::NeoBus(None), |known| {
            matches!(known, Object::NeoBus(None))
        })),
        ("EventPriority", field) if field.starts_with("static.") => {
            let priority = EVENT_PRIORITIES
                .iter()
                .position(|name| *name == &field[7..])?;
            Some(constant(
                Object::NeoPriority(priority),
                |known| matches!(known, Object::NeoPriority(other) if *other == priority),
            ))
        }
        ("IEventBus", "addListener") => {
            let Some(Object::NeoBus(bus)) = this else {
                return None;
            };
            const CONSUMER: &str = "Ljava/util/function/Consumer;";
            const PRIORITY: &str = "Lnet/neoforged/bus/api/EventPriority;";
            const CLASS: &str = "Ljava/lang/Class;";
            let parameters = descriptor.strip_prefix('(')?.strip_suffix(")V")?;
            // (priority, receiveCanceled, event class, lambda), by the overload's parameters.
            let (priority, receive_canceled, named, lambda) = match arguments {
                [lambda] if parameters == CONSUMER => (2, false, None, *lambda),
                [priority, lambda] if parameters == format!("{PRIORITY}{CONSUMER}") => {
                    (priority_of(*priority)?, false, None, *lambda)
                }
                [priority, receive, lambda] if parameters == format!("{PRIORITY}Z{CONSUMER}") => {
                    (priority_of(*priority)?, *receive != 0, None, *lambda)
                }
                [named, lambda] if parameters == format!("{CLASS}{CONSUMER}") => {
                    (2, false, Some(*named), *lambda)
                }
                [priority, receive, named, lambda]
                    if parameters == format!("{PRIORITY}Z{CLASS}{CONSUMER}") =>
                {
                    (
                        priority_of(*priority)?,
                        *receive != 0,
                        Some(*named),
                        *lambda,
                    )
                }
                _ => return None,
            };
            let event = match named {
                Some(word) => module.class_of(word)?.1?.to_owned(),
                None => event_class(&module.lambda_call(lambda)?.0.2)?,
            };
            // The listener lives as long as the bus: the lambda stays where it was made.
            retain();
            listen(
                bus,
                event,
                priority,
                receive_canceled,
                Target::Lambda(lambda),
            );
            Some(0)
        }
        ("IEventBus", "post") => {
            let Some(Object::NeoBus(bus)) = this else {
                return None;
            };
            let word = *arguments.first()?;
            let Object::NeoEvent(posted) = argument(word)? else {
                return None;
            };
            post_from_mod(module, bus, word, &posted);
            Some(word)
        }
        // A mod's subclass of `BreakBlockEvent`, made with its constructor's arguments.
        (_, "<init>")
            if descriptor.starts_with(
                "(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/entity/player/Player;)L",
            ) =>
        {
            let own = descriptor.split(")L").nth(1)?.strip_suffix(';')?;
            let (Object::World(world), Object::Pos(x, y, z), Object::State(state)) = (
                argument(arguments[0])?,
                argument(arguments[1])?,
                argument(arguments[2])?,
            ) else {
                return None;
            };
            let player = match argument(arguments[3]) {
                Some(Object::Player(player)) => Some(player),
                _ => None,
            };
            let event = Event::Block {
                class: BREAK_BLOCK,
                subclass: Some(Arc::from(own)),
                world,
                pos: BlockPos::new(x, y, z),
                state,
                player,
                sides: 0,
            };
            Some(add(Object::NeoEvent(Posted {
                event,
                canceled: Rc::new(Cell::new(false)),
            })))
        }
        ("IEventBus", "register") => {
            let Some(Object::NeoBus(bus)) = this else {
                return None;
            };
            retain();
            register(module, bus, *arguments.first()?)?;
            Some(0)
        }
        // Forge's EventBus 7: the mod's bus group from its loading context, the game's group,
        // an event's bus in a group (`getBus`) or the game's (`BUS`), and listeners on it.
        ("FMLJavaModLoadingContext", "getModBusGroup") => match this? {
            Object::NeoBus(bus) => Some(add(Object::NeoBus(bus))),
            _ => None,
        },
        ("BusGroup", "static.DEFAULT") => Some(constant(Object::NeoBus(None), |known| {
            matches!(known, Object::NeoBus(None))
        })),
        (_, "getBus")
            if descriptor
                == "(Lnet/minecraftforge/eventbus/api/bus/BusGroup;)Lnet/minecraftforge/eventbus/api/bus/EventBus;" =>
        {
            let Object::NeoBus(bus) = argument(arguments[0])? else { return None };
            Some(add(Object::ForgeBus(bus, Arc::from(full))))
        }
        (_, "static.BUS") if full.starts_with("net/minecraftforge/") => {
            Some(add(Object::ForgeBus(None, Arc::from(full))))
        }
        ("EventBus" | "CancellableEventBus", "addListener") => {
            let Some(Object::ForgeBus(bus, event)) = this else { return None };
            // `addListener(listener)`, or `(priority, listener)` with Forge's priority byte.
            let (priority, lambda) = match arguments {
                [lambda] => (2, *lambda),
                [byte, lambda] if descriptor.starts_with("(B") => {
                    let priority = match *byte as i8 {
                        96.. => 0,
                        32..=95 => 1,
                        -31..=31 => 2,
                        -95..=-32 => 3,
                        _ => 4,
                    };
                    (priority, *lambda)
                }
                _ => return None,
            };
            retain();
            listen(bus, event.to_string(), priority, false, Target::Lambda(lambda));
            Some(constant(Object::Inert, |known| matches!(known, Object::Inert)))
        }
        ("BusGroup", "register") => {
            let Some(Object::NeoBus(bus)) = this else { return None };
            retain();
            register(module, bus, *arguments.get(1)?)?;
            Some(pumpkin_hybrid_compat::aot::general_runtime::array_list()?)
        }
        ("MethodHandles", "lookup") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        ("ModContainer", "getModId") => match this? {
            Object::NeoContainer(id) => Some(string(&id)),
            _ => None,
        },
        ("RegisterCommandsEvent", "getDispatcher") => match posted(this)?.event {
            Event::RegisterCommands => Some(add(Object::Dispatcher)),
            _ => None,
        },
        (_, "getServer") => match posted(this)?.event {
            Event::Server(_, server) => Some(add(Object::Server(server))),
            _ => None,
        },
        (_, "getLevel") => {
            let posted = posted(this)?;
            let world = match &posted.event {
                Event::PlayerJoin(player) => player.world(),
                event => event.level()?.clone(),
            };
            Some(add(Object::World(world)))
        }
        (_, "getEntity") => match posted(this)?.event {
            Event::Player(_, player) | Event::Respawn(player, _) | Event::PlayerJoin(player) => {
                Some(add(Object::Player(player)))
            }
            Event::EntityJoin(_, entity) => Some(add(Object::Entity(entity))),
            _ => None,
        },
        (_, "getPlayer") => match posted(this)?.event {
            Event::Block {
                player: Some(player),
                ..
            } => Some(add(Object::Player(player))),
            _ => None,
        },
        (_, "getPos") => match posted(this)?.event {
            Event::Block { pos, .. } => Some(add(Object::Pos(pos.0.x, pos.0.y, pos.0.z))),
            _ => None,
        },
        (_, "getState") => match posted(this)?.event {
            Event::Block { state, .. } => Some(add(Object::State(state))),
            _ => None,
        },
        // An `EnumSet`, which the module's code uses as a `Collection`: one of its lists.
        (_, "getNotifiedSides") => match posted(this)?.event {
            Event::Block {
                class: NEIGHBOR_NOTIFY,
        subclass: None,
                sides,
                ..
            } => {
                let list = array_list()?;
                for side in BlockDirection::all() {
                    if sides & 1 << side as u8 != 0 {
                        list_push(list, add(Object::Direction(side)))?;
                    }
                }
                Some(list)
            }
            _ => None,
        },
        (_, "getForceRedstoneUpdate") => posted(this).map(|_| 0),
        (_, "loadedFromDisk") => match posted(this)?.event {
            Event::PlayerJoin(_) | Event::EntityJoin(..) => Some(0),
            _ => None,
        },
        (_, "isEndConquered") => match posted(this)?.event {
            Event::Respawn(_, end_conquered) => Some(i64::from(end_conquered)),
            _ => None,
        },
        (_, "hasTime") => posted(this).map(|_| 1),
        (_, "isCanceled") => {
            let posted = posted(this)?;
            posted
                .event
                .cancellable()
                .then(|| i64::from(posted.canceled.get()))
        }
        (_, "setCanceled") => {
            let posted = posted(this)?;
            // NeoForge throws for an event that cannot be cancelled.
            posted.event.cancellable().then(|| {
                posted.canceled.set(*arguments.first().unwrap_or(&0) != 0);
                0
            })
        }
        (_, "instanceof") => match this? {
            Object::NeoEvent(posted) => {
                let event = &posted.event;
                let simple = event.class().rsplit('/').next();
                let own = matches!(event, Event::Block { subclass: Some(own), .. }
                    if own.rsplit('/').next() == Some(class));
                Some(i64::from(
                    own || simple == Some(class)
                        || class == "Event"
                        || event.supertypes().contains(&class),
                ))
            }
            Object::NeoBus(_) => Some(i64::from(class == "IEventBus")),
            _ => None,
        },
        _ => None,
    };
    answer.map(Some)
}
