//! The server's hooks for mixins on items, item entities, players, neighbor updates and chunk
//! data (see the patch `fabric-forgeendertech-hooks`): each runs the mod's handler where vanilla
//! runs its target, with the server's objects the handler reads.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use pumpkin_core::entity::EntityBase;
use pumpkin_core::entity::player::Player;
use pumpkin_core::world::World;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::MaxDamageImpl;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_hybrid_compat::aot::general::ServerInjection;
use pumpkin_hybrid_compat::aot::general_runtime::{
    GeneralModule, read_array, read_integer, read_string, string,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::vector2::Vector2;

use super::{Object, SERVER, add, argument, position, run, warn};

const UTIL: &str = "net/minecraft/util/Util";
const ITEM_ENTITY: &str = "net/minecraft/world/entity/item/ItemEntity";
const SERVER_PLAYER: &str = "net/minecraft/server/level/ServerPlayer";
const ITEM_STACK: &str = "net/minecraft/world/item/ItemStack";
const NEIGHBOR_UPDATER: &str = "net/minecraft/world/level/redstone/CollectingNeighborUpdater";
const CHUNK_DATA: &str = "net/minecraft/world/level/chunk/storage/SerializableChunkData";
const CHUNK_MAP: &str = "net/minecraft/server/level/ChunkMap";
const BREWING_STAND: &str = "net/minecraft/world/level/block/entity/BrewingStandBlockEntity";
const BRUSH: &str = "net/minecraft/world/item/BrushItem";

/// `Util.shutdownExecutors`, which runs once the server stopped.
static SHUTDOWN: OnceLock<ServerInjection> = OnceLock::new();

fn callback() -> i64 {
    add(Object::Callback(Rc::new(Cell::new(false))))
}

fn returnable(value: i64) -> (i64, Rc<RefCell<(bool, i64)>>) {
    let state = Rc::new(RefCell::new((false, value)));
    (add(Object::Returnable(state.clone())), state)
}

fn stack(stack: &ItemStack) -> i64 {
    add(Object::Stack(Rc::new(RefCell::new(stack.clone()))))
}

/// The server's own `Arc` of a player, which the mod's objects keep.
fn player(player: &Player) -> i64 {
    player
        .world()
        .get_player_by_uuid(player.gameprofile.id)
        .map_or(0, |player| add(Object::Player(player)))
}

/// The level of a dimension, by its folder.
fn level(dimension: &Path) -> Option<Arc<World>> {
    let server = SERVER.get().and_then(std::sync::Weak::upgrade)?;
    server
        .worlds
        .load()
        .iter()
        .find(|world| world.level.level_folder.dim_folder == dimension)
        .cloned()
}

/// With `PUMPKIN_AOT_TRACE`, how often each hook ran, printed as the server stops.
static HOOK_RUNS: std::sync::Mutex<std::collections::BTreeMap<String, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn trace_hooks() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("PUMPKIN_AOT_TRACE").is_some())
}

/// Runs a hook's handler in a scope of its own; a failure is logged with the hook's name. The
/// server object it returned, read before the scope ends.
fn hooked(
    module: &GeneralModule,
    injection: &ServerInjection,
    words: impl FnOnce() -> Vec<i64>,
) -> Option<Option<Object>> {
    if trace_hooks() {
        *HOOK_RUNS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(format!("{}.{}", injection.target.rsplit('/').next().unwrap_or_default(), injection.method))
            .or_default() += 1;
    }
    // In the permanent arena, where the mod's state the handler changes lives.
    let ran = super::reclaimable(module, || {
        super::together(|| run(module, injection, &words()).map(argument))
    })
    .ok()
    .flatten();
    if ran.is_none() {
        warn(&format!(
            "{}.{}: el manejador {}.{} falló",
            injection.target.rsplit('/').next().unwrap_or_default(),
            injection.method,
            injection.mixin,
            injection.handler
        ));
    }
    ran
}

/// The handler at `ServerPlayer.tick`'s end.
static PLAYER_TICK: OnceLock<ServerInjection> = OnceLock::new();

/// Whether `players_ticked` has something to run.
pub(super) fn ticks_players() -> bool {
    PLAYER_TICK.get().is_some()
}

/// Runs that handler for every player, once the server's tick is done with them.
pub(super) fn players_ticked(server: &pumpkin_core::server::Server) {
    let (Some(module), Some(injection)) = (super::MODULE.get(), PLAYER_TICK.get()) else {
        return;
    };
    for world in server.worlds.load().iter() {
        for who in world.players.load().iter() {
            hooked(module, injection, || vec![player(who), callback()]);
            for tag in super::entities::riders_to_leave(who) {
                super::reclaimable(module, || super::together(|| shoulder_left(who, super::codecs::new_compound(tag)))).ok();
            }
        }
    }
}

/// The handler where `Player.respawnEntityOnShoulder` makes the entity.
static SHOULDER_LEFT: OnceLock<ServerInjection> = OnceLock::new();

/// Runs that handler on what leaves a player's shoulder, which the mod takes back itself.
pub(super) fn shoulder_left(who: &Player, tag: i64) -> Option<()> {
    run(super::MODULE.get()?, SHOULDER_LEFT.get()?, &[player(who), tag, callback()]).map(|_| ())
}

/// The mods' `@WrapOperation`s of what a brewing stand asks its recipes.
struct Brewing {
    module: Arc<GeneralModule>,
    brewable: ServerInjection,
    brew: ServerInjection,
}

const RECIPES: &str = "pumpkin/codecs/RecipeManager";
type Slots = [ItemStack; pumpkin_core::block::entities::brewing_stand::BrewingStandBlockEntity::INVENTORY_SIZE];

impl Brewing {
    /// The slots, the server's own call and both together, as `RecipeManager.brewing` makes them.
    fn slots(items: &Slots) -> Option<(i64, i64, i64)> {
        const STACK: &str = "Lnet/minecraft/world/item/ItemStack;";
        let made = super::values::helper_of(
            RECIPES,
            "brewing",
            &format!("({})[Ljava/lang/Object;", STACK.repeat(items.len())),
            &items.each_ref().map(stack),
        )?;
        let [slots, own, _] = read_array(made)?[..] else { return None };
        Some((slots, own, made))
    }

    fn run<R>(&self, calls: impl FnOnce() -> Option<R>) -> Option<R> {
        super::reclaimable(&self.module, || super::together(calls)).ok().flatten()
    }
}

impl pumpkin_core::block::entities::brewing_stand::BrewingHooks for Brewing {
    fn is_brewable(&self, world: &Arc<World>, items: &Slots) -> bool {
        self.run(|| {
            let (slots, own, _) = Self::slots(items)?;
            run(&self.module, &self.brewable, &[add(Object::Inert), slots, own, add(Object::World(world.clone()))])
        })
        .is_some_and(|brewable| brewable != 0)
    }

    fn brew(&self, world: &Arc<World>, at: &pumpkin_util::math::position::BlockPos, items: &Slots) -> Option<Slots> {
        self.run(|| {
            let (slots, own, made) = Self::slots(items)?;
            let at = add(Object::Pos(at.0.x, at.0.y, at.0.z));
            run(&self.module, &self.brew, &[add(Object::World(world.clone())), at, slots, own])?;
            let brewed = super::values::helper_of(RECIPES, "brewed", "([Ljava/lang/Object;)[Ljava/lang/Object;", &[made])?;
            read_array(brewed)?
                .into_iter()
                .map(|word| super::items::with_stack(&argument(word)?, Clone::clone))
                .collect::<Option<Vec<_>>>()?
                .try_into()
                .ok()
        })
    }
}

/// Installs the hooks the installed mods' injections need, once their initializers ran.
pub(super) fn install(
    module: &Arc<GeneralModule>,
    injections: &[ServerInjection],
    find: &dyn Fn(&str, &str) -> Option<ServerInjection>,
) -> pumpkin_hybrid_compat::Result<()> {
    let wrapped = |call: &str| {
        let point = format!("WRAP {BREWING_STAND}.{call}(");
        injections.iter().find(|injection| injection.point.starts_with(&point)).cloned()
    };
    if let (Some(brewable), Some(brew)) = (wrapped("isBrewable"), wrapped("doBrew")) {
        pumpkin_core::block::entities::brewing_stand::BREWING_HOOKS
            .set(Box::new(Brewing { module: module.clone(), brewable, brew }))
            .map_err(|_| "ya hay ganchos del soporte para pociones")?;
    }
    let slots = ["IngredientsSlot", "PotionSlot"]
        .map(|slot| find(&format!("net/minecraft/world/inventory/BrewingStandMenu${slot}"), "mayPlace"));
    if slots.iter().any(Option::is_some) {
        let module = module.clone();
        pumpkin_inventory::brewing::brewing_screen_handler::BREWING_SLOT_HOOK
            .set(Box::new(move |ingredient, item| {
                let Some(injection) = &slots[usize::from(!ingredient)] else { return false };
                let mut answer = None;
                hooked(&module, injection, || {
                    let (word, state) = returnable(0);
                    answer = Some(state);
                    vec![add(Object::Inert), stack(item), word]
                });
                let Some((cancelled, value)) = answer.map(|state| *state.borrow()) else { return false };
                cancelled && pumpkin_hybrid_compat::aot::general_runtime::boolean(true) == Some(value)
            }))
            .map_err(|_| "ya hay un gancho de las ranuras de pociones")?;
    }
    pumpkin_inventory::screen_handler::ITEM_CLICK_HOOK
        .set(Box::new(super::items::clicked_on))
        .map_err(|_| "ya hay un gancho de los clics en objetos")?;
    if let Some(injection) = find(UTIL, "shutdownExecutors") {
        SHUTDOWN.set(injection).ok();
    }
    if let Some(injection) = find("net/minecraft/world/entity/player/Player", "respawnEntityOnShoulder") {
        SHOULDER_LEFT.set(injection).ok();
    }
    if let Some(injection) = find(SERVER_PLAYER, "tick") {
        PLAYER_TICK.set(injection).ok();
    }
    if let Some(injection) = find(ITEM_ENTITY, "tick") {
        let module = module.clone();
        pumpkin_core::world::ITEM_ENTITY_TICK_HOOK
            .set(Box::new(move |entity| {
                let entity: *const _ = entity;
                hooked(&module, &injection, || {
                    vec![add(Object::ItemEntity(entity)), callback()]
                });
            }))
            .map_err(|_| "ya hay un gancho de ItemEntity.tick")?;
    }
    if let Some(injection) = find(SERVER_PLAYER, "drop") {
        let module = module.clone();
        pumpkin_core::world::PLAYER_DROP_HOOK
            .set(Box::new(move |who, entity| {
                let entity: *const _ = &**entity;
                hooked(&module, &injection, || {
                    let item = entity_stack(entity);
                    vec![
                        player(who),
                        add(Object::Stack(Rc::new(RefCell::new(item)))),
                        0,
                        add(Object::Inert),
                        returnable(add(Object::ItemEntity(entity))).0,
                    ]
                });
            }))
            .map_err(|_| "ya hay un gancho de ServerPlayer.drop")?;
    }
    if let Some(injection) = find(ITEM_STACK, "finishUsingItem") {
        let module = module.clone();
        pumpkin_core::world::FINISH_USING_ITEM_HOOK
            .set(Box::new(move |world, item, entity: &dyn EntityBase| {
                hooked(&module, &injection, || {
                    // shortcut: only a player is a `LivingEntity` the mod's objects can hold;
                    // upgrade when a mod reads another entity that finishes using an item.
                    let living = entity
                        .get_player()
                        .map_or_else(|| add(Object::Inert), player);
                    vec![
                        stack(item),
                        add(Object::World(world.clone())),
                        living,
                        returnable(0).0,
                    ]
                });
            }))
            .map_err(|_| "ya hay un gancho de ItemStack.finishUsingItem")?;
    }
    if let Some(injection) = find(ITEM_STACK, "inventoryTick") {
        let module = module.clone();
        pumpkin_core::world::INVENTORY_TICK_HOOK
            .set(Box::new(move |who, item, equipped| {
                hooked(&module, &injection, || {
                    // shortcut: the stack is a copy, so what the handler changes in it is lost;
                    // upgrade when a mod changes a ticked stack on the server.
                    vec![
                        stack(item),
                        add(Object::World(who.world())),
                        player(who),
                        if equipped { add(Object::Inert) } else { 0 },
                        callback(),
                    ]
                });
            }))
            .map_err(|_| "ya hay un gancho de ItemStack.inventoryTick")?;
    }
    if let Some(injection) = find(ITEM_STACK, "isValidRepairItem") {
        let module = module.clone();
        pumpkin_data::item_stack::VALID_REPAIR_ITEM_HOOK
            .set(Box::new(move |item, repair| {
                let mut answer = None;
                hooked(&module, &injection, || {
                    let (word, state) = returnable(0);
                    answer = Some(state);
                    vec![stack(item), stack(repair), word]
                })?;
                let (cancelled, value) = *answer?.borrow();
                cancelled.then(|| {
                    pumpkin_hybrid_compat::aot::general_runtime::boolean(true) == Some(value)
                })
            }))
            .map_err(|_| "ya hay un gancho de ItemStack.isValidRepairItem")?;
    }
    if let Some(injection) = find(ITEM_STACK, "<init>") {
        created_stacks(module, &injection)?;
    }
    if super::neoforge::installed() {
        pumpkin_core::world::ENTITY_JOIN_HOOK
            .set(Box::new(super::neoforge::entity_joined))
            .map_err(|_| "ya hay un gancho de entidades que entran en un nivel")?;
    }
    let neighbors = find(NEIGHBOR_UPDATER, "updateNeighborsAtExceptFromFacing");
    // NeoForge's `NeighborNotifyEvent` comes before the updates, as the mixin's handler.
    if neighbors.is_some() || super::neoforge::installed() {
        let module = module.clone();
        pumpkin_core::world::NEIGHBORS_UPDATE_HOOK
            .set(Box::new(move |world, pos, block, except| {
                super::neoforge::neighbors_notified(world, *pos, except);
                let Some(injection) = &neighbors else {
                    return;
                };
                hooked(&module, injection, || {
                    vec![
                        add(Object::Updater(world.clone())),
                        add(Object::Pos(pos.0.x, pos.0.y, pos.0.z)),
                        add(Object::Block(pumpkin_data::Block::from_id(block.id))),
                        except.map_or(0, |side| add(Object::Direction(side))),
                        // The orientation: experimental redstone, which the server has off.
                        0,
                        callback(),
                    ]
                });
            }))
            .map_err(|_| "ya hay un gancho de actualizaciones de vecinos")?;
    }
    if let Some(injection) = find(BRUSH, "onUseTick") {
        let module = module.clone();
        pumpkin_core::world::BRUSH_TARGET_HOOK
            .set(Box::new(move |who, item, pos| {
                let target = hooked(&module, &injection, || {
                    vec![
                        add(Object::Inert),
                        add(Object::Hit(pos.0.x, pos.0.y, pos.0.z)),
                        add(Object::World(who.world())),
                        player(who),
                        stack(item),
                        i64::from(pumpkin_core::item::ItemBehaviour::get_use_duration(
                            &pumpkin_core::item::items::brush::BrushItem,
                        )),
                    ]
                });
                position(target.flatten()).unwrap_or(pos)
            }))
            .map_err(|_| "ya hay un gancho del pincel")?;
    }
    if let Some(injection) = find(CHUNK_DATA, "parse") {
        let module = module.clone();
        pumpkin_world::generation::code_hooks::CHUNK_DATA_LOADED
            .set(Box::new(move |dimension, pos, structures| {
                // shortcut: a chunk read before the server runs (its spawn area) has no level
                // for the handler yet; upgrade when the levels are known before they load.
                let Some(world) = level(dimension) else {
                    return;
                };
                hooked(&module, &injection, || {
                    let mut root = NbtCompound::new();
                    // shortcut: the handler checks only that the tag has a status.
                    root.put_string("Status", "minecraft:full".to_owned());
                    root.put_int("xPos", pos.x);
                    root.put_int("zPos", pos.y);
                    root.put_compound("structures", structures.clone());
                    vec![
                        add(Object::World(world)),
                        add(Object::Inert),
                        add(Object::Compound(Rc::new(RefCell::new(root)))),
                        returnable(0).0,
                    ]
                });
            }))
            .map_err(|_| "ya hay un gancho de lectura de chunks")?;
    }
    if let Some(injection) = find(CHUNK_MAP, "save") {
        let module = module.clone();
        pumpkin_world::generation::code_hooks::CHUNK_DATA_SAVING
            .set(Box::new(move |dimension, pos: Vector2<i32>| {
                let Some(world) = level(dimension) else {
                    return NbtCompound::new();
                };
                let data = hooked(&module, &injection, || {
                    vec![
                        add(Object::Inert),
                        add(Object::World(world.clone())),
                        add(Object::Chunk(world.clone(), pos.x, pos.y)),
                    ]
                });
                match data.flatten() {
                    Some(Object::ChunkSave(structures)) => structures.take(),
                    _ => NbtCompound::new(),
                }
            }))
            .map_err(|_| "ya hay un gancho de guardado de chunks")?;
    }
    Ok(())
}

/// Runs `Util.shutdownExecutors`'s handler, as the server has stopped.
pub(super) fn shutdown(module: &GeneralModule) {
    if let Some(injection) = SHUTDOWN.get() {
        hooked(module, injection, || vec![callback()]);
    }
    if trace_hooks() {
        for (hook, runs) in HOOK_RUNS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
            eprintln!("HOOK RUNS {hook} {runs}");
        }
    }
}

/// The components the handlers of `ItemStack`'s constructor set for each item, which depend on
/// the item alone until a restart: the hook sets them in each new stack without the module.
fn created_stacks(
    module: &GeneralModule,
    injection: &ServerInjection,
) -> pumpkin_hybrid_compat::Result<()> {
    let mut max_damage = Vec::new();
    let mut any = false;
    for item in (0..=u16::MAX).map_while(Item::from_id) {
        let sets = Rc::new(RefCell::new(Vec::new()));
        hooked(module, injection, || {
            vec![
                add(Object::Inert),
                add(Object::ItemHolder(super::items::item_object(item))),
                1,
                add(Object::ComponentPatch(sets.clone())),
                callback(),
            ]
        })
        .ok_or("ItemStack.<init>: el manejador falló")?;
        let mut damage = None;
        for (slot, value) in sets.take() {
            match slot {
                DataComponent::MaxDamage => {
                    damage = Some(read_integer(value).ok_or("MAX_DAMAGE sin entero")?)
                }
                other => {
                    return Err(format!(
                        "ItemStack.<init>: el mod pone {other:?}, fuera del contrato"
                    )
                    .into());
                }
            }
        }
        any |= damage.is_some();
        max_damage.push(damage);
    }
    println!(
        "Mixins del servidor: ItemStack.<init> cambia {} objetos",
        max_damage.iter().flatten().count()
    );
    if any {
        let max_damage = max_damage.into_boxed_slice();
        pumpkin_data::item_stack::STACK_CREATED_HOOK
            .set(Box::new(move |stack| {
                if let Some(Some(damage)) = max_damage.get(usize::from(stack.item.id)) {
                    stack.set_data_component(MaxDamageImpl {
                        max_damage: *damage,
                    });
                }
            }))
            .map_err(|_| "ya hay un gancho de ItemStack.<init>")?;
    }
    Ok(())
}

/// A copy of an item entity's stack.
fn entity_stack(entity: *const pumpkin_core::entity::item::ItemEntity) -> ItemStack {
    // SAFETY: the entity is lent for the hook's call; its object goes with the call's scope.
    unsafe { &*entity }.item_stack()
}

pub(super) fn compound<R>(object: &Object, f: impl FnOnce(&mut NbtCompound) -> R) -> Option<R> {
    match object {
        Object::Compound(tag) | Object::ChunkSave(tag) => Some(f(&mut tag.borrow_mut())),
        _ => None,
    }
}

/// The tag of an NBT object the module holds.
pub(super) fn tag_of(word: i64) -> Option<NbtTag> {
    Some(match argument(word)? {
        Object::Compound(tag) => NbtTag::Compound(tag.borrow().clone()),
        Object::ListTag(list) => NbtTag::List(list.borrow().clone()),
        Object::LongArray(values) => NbtTag::LongArray(values.to_vec()),
        Object::Nbt(tag) => tag,
        _ => return None,
    })
}

/// The object of an NBT tag for the module.
pub(super) fn object_of(tag: &NbtTag) -> Option<i64> {
    Some(match tag {
        NbtTag::Compound(tag) => add(Object::Compound(Rc::new(RefCell::new(tag.clone())))),
        NbtTag::List(list) => add(Object::ListTag(Rc::new(RefCell::new(list.clone())))),
        NbtTag::LongArray(values) => add(Object::LongArray(values.as_slice().into())),
        other => add(Object::Nbt(other.clone())),
    })
}

/// The elements of a list or, as Java's `CollectionTag` has them, of an array: codecs write a list
/// of whole numbers as one.
pub(super) fn elements_of(tag: &Object) -> Option<Vec<NbtTag>> {
    Some(match tag {
        Object::ListTag(list) => list.borrow().clone(),
        Object::Nbt(NbtTag::IntArray(values)) => values.iter().map(|value| NbtTag::Int(*value)).collect(),
        Object::Nbt(NbtTag::ByteArray(values)) => values.iter().map(|value| NbtTag::Byte(*value)).collect(),
        Object::LongArray(values) => values.iter().map(|value| NbtTag::Long(*value)).collect(),
        _ => return None,
    })
}

/// The calls on the objects of these hooks.
pub(super) fn serve(
    class: &str,
    name: &str,
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let key = || read_string(arguments[0]);
    let answer = match (class, name) {
        // By the receiver: a mixin's `@Shadow` names the mixin's class.
        (_, "getItem") if matches!(this, Some(Object::ItemEntity(_))) => match this? {
            Object::ItemEntity(entity) => {
                add(Object::Stack(Rc::new(RefCell::new(entity_stack(entity)))))
            }
            _ => return None,
        },
        ("ItemEntity", "instanceof") => match this {
            Some(Object::ItemEntity(_)) => 1,
            Some(Object::Entity(entity)) => entity.get_item_entity().is_some().into(),
            _ => 0,
        },
        ("BlockHitResult", "getBlockPos") => match this? {
            Object::Hit(x, y, z) => add(Object::Pos(x, y, z)),
            _ => return None,
        },
        (_, "get.level") if matches!(this, Some(Object::Updater(_))) => match this? {
            Object::Updater(world) => add(Object::World(world)),
            _ => return None,
        },
        ("Holder", "isBound") if matches!(this, Some(Object::ItemHolder(_))) => 1,
        ("Holder", "value") => match this? {
            Object::ItemHolder(item) => item,
            _ => return None,
        },
        ("PatchedDataComponentMap", "set") => match this? {
            Object::ComponentPatch(sets) => {
                let Object::VanillaComponent(slot) = argument(arguments[0])? else {
                    return None;
                };
                sets.borrow_mut().push((slot, arguments[1]));
                // The previous value: a new stack's patch has none.
                0
            }
            _ => return None,
        },
        ("DataComponents", static_name) if static_name.starts_with("static.") => {
            let slot =
                DataComponent::try_from_name(&static_name["static.".len()..].to_ascii_lowercase())?;
            super::constant(
                Object::VanillaComponent(slot),
                |known| matches!(known, Object::VanillaComponent(other) if *other == slot),
            )
        }
        // `SerializableChunkData.copyOf`, as `ChunkMap.save`'s redirect calls it: its structure
        // data is what code mods add, saved with the chunk's custom data.
        ("SerializableChunkData", "copyOf") => {
            add(Object::ChunkSave(Rc::new(RefCell::new(NbtCompound::new()))))
        }
        ("SerializableChunkData", "structureData") => match this? {
            Object::ChunkSave(tag) => add(Object::Compound(tag)),
            _ => return None,
        },
        ("CompoundTag", "<init>") => {
            add(Object::Compound(Rc::new(RefCell::new(NbtCompound::new()))))
        }
        ("CompoundTag", "instanceof") => matches!(this, Some(Object::Compound(_))).into(),
        ("CompoundTag", "contains") => {
            let key = key()?;
            compound(&this?, |tag| tag.child_tags.contains_key(key.as_str()))?.into()
        }
        ("CompoundTag", "getIntOr") => {
            compound(&this?, |tag| match tag.child_tags.get(key()?.as_str()) {
                Some(NbtTag::Int(value)) => Some(i64::from(*value)),
                _ => Some(arguments[1]),
            })??
        }
        ("CompoundTag", "getCompoundOrEmpty") => {
            let child =
                compound(&this?, |tag| tag.get_compound(&key()?).cloned())?.unwrap_or_default();
            add(Object::Compound(Rc::new(RefCell::new(child))))
        }
        ("CompoundTag", "put") => {
            let value = tag_of(arguments[1])?;
            let key = key()?;
            compound(&this?, |tag| tag.child_tags.insert(key.into(), value))?;
            0
        }
        ("CompoundTag", "putString") => {
            let (key, value) = (key()?, read_string(arguments[1])?);
            compound(&this?, |tag| tag.put_string(&key, value))?;
            0
        }
        ("CompoundTag", "getStringOr") => {
            compound(&this?, |tag| match tag.child_tags.get(key()?.as_str()) {
                Some(NbtTag::String(value)) => Some(string(value.as_ref())),
                _ => Some(arguments[1]),
            })??
        }
        ("CompoundTag", "isEmpty") => compound(&this?, |tag| tag.is_empty())?.into(),
        ("CompoundTag", "putLong") => {
            let key = key()?;
            compound(&this?, |tag| tag.put(&key, NbtTag::Long(arguments[1])))?;
            0
        }
        ("CompoundTag", "putInt") => {
            let (key, value) = (key()?, arguments[1] as i32);
            compound(&this?, |tag| tag.put(&key, NbtTag::Int(value)))?;
            0
        }
        ("CompoundTag", "putBoolean") => {
            let (key, value) = (key()?, arguments[1] != 0);
            compound(&this?, |tag| tag.put(&key, NbtTag::Byte(i8::from(value))))?;
            0
        }
        ("CompoundTag", "getLongOr") => {
            compound(&this?, |tag| match tag.child_tags.get(key()?.as_str()) {
                Some(NbtTag::Long(value)) => Some(*value),
                _ => Some(arguments[1]),
            })??
        }
        ("CompoundTag", "getBooleanOr") => {
            compound(&this?, |tag| match tag.child_tags.get(key()?.as_str()) {
                Some(NbtTag::Byte(value)) => Some(i64::from(*value != 0)),
                _ => Some(arguments[1]),
            })??
        }
        // The value of `getCompound`'s `Optional`, or null: the module wraps it.
        ("CompoundTag", "getCompound") => {
            let child = compound(&this?, |tag| tag.get_compound(&key()?).cloned())?;
            child.map_or(0, |child| add(Object::Compound(Rc::new(RefCell::new(child)))))
        }
        ("CompoundTag", "getListOrEmpty") => {
            let list = compound(&this?, |tag| match tag.child_tags.get(key()?.as_str()) {
                Some(NbtTag::List(list)) => Some(list.clone()),
                _ => Some(Vec::new()),
            })??;
            add(Object::ListTag(Rc::new(RefCell::new(list))))
        }
        ("Tag", "instanceof") => matches!(
            this,
            Some(Object::Compound(_) | Object::ListTag(_) | Object::LongArray(_))
        )
        .into(),
        ("ListTag", "<init>") => add(Object::ListTag(Rc::new(RefCell::new(Vec::new())))),
        ("ListTag", "instanceof") => matches!(this, Some(Object::ListTag(_))).into(),
        (_, "add") if matches!(this, Some(Object::ListTag(_))) => {
            let Some(Object::ListTag(list)) = this else { return None };
            list.borrow_mut().push(tag_of(arguments[0])?);
            1
        }
        (_, "addAll") if matches!(this, Some(Object::ListTag(_))) => {
            let (Some(Object::ListTag(list)), Some(Object::ListTag(other))) = (this, argument(arguments[0])) else {
                return None;
            };
            let other = other.borrow().clone();
            let changed = !other.is_empty();
            list.borrow_mut().extend(other);
            changed.into()
        }
        (_, "iterator") if this.as_ref().is_some_and(|this| elements_of(this).is_some()) => {
            add(Object::TagIterator(Rc::new(RefCell::new((elements_of(&this?)?, 0)))))
        }
        ("Iterator", "hasNext") if matches!(this, Some(Object::TagIterator(_))) => {
            let Some(Object::TagIterator(at)) = this else { return None };
            let (elements, next) = &*at.borrow();
            (*next < elements.len()).into()
        }
        ("Iterator", "next") if matches!(this, Some(Object::TagIterator(_))) => {
            let Some(Object::TagIterator(at)) = this else { return None };
            let mut at = at.borrow_mut();
            let (elements, next) = &mut *at;
            // shortcut: past the end is refused, not Java's `NoSuchElementException`.
            let tag = elements.get(*next)?.clone();
            *next += 1;
            object_of(&tag)?
        }
        // Its elements, of which the module makes a stream (`mixins::optional_host_results`).
        ("ListTag", "stream") => match this? {
            Object::ListTag(list) => {
                let elements: Option<Vec<i64>> = list.borrow().iter().map(object_of).collect();
                pumpkin_hybrid_compat::aot::general_runtime::object_array(&elements?)
            }
            _ => return None,
        },
        (_, "size") if matches!(this, Some(Object::ListTag(_))) => {
            let Some(Object::ListTag(list)) = this else { return None };
            list.borrow().len() as i64
        }
        ("LongArrayTag", "<init>") => {
            let values = pumpkin_hybrid_compat::aot::general_runtime::read_array(arguments[0])?;
            add(Object::LongArray(values.into()))
        }
        ("LongArrayTag", "instanceof") => matches!(this, Some(Object::LongArray(_))).into(),
        ("LongArrayTag", "getAsLongArray") => match this? {
            Object::LongArray(values) => pumpkin_hybrid_compat::aot::general_runtime::long_array(&values),
            _ => return None,
        },
        _ => return None,
    };
    Some(Some(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrays_have_elements_as_lists_do() {
        let list = Object::ListTag(Rc::new(RefCell::new(vec![NbtTag::Int(1), NbtTag::Int(2)])));
        assert_eq!(elements_of(&list), elements_of(&Object::Nbt(NbtTag::IntArray(vec![1, 2]))));
        assert_eq!(elements_of(&Object::LongArray([3].as_slice().into())), Some(vec![NbtTag::Long(3)]));
        assert_eq!(elements_of(&Object::Nbt(NbtTag::Int(1))), None);
    }
}
