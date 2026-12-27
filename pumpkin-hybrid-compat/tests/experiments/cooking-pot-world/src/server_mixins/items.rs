//! Items a code mod defines with its own `Item` subclass, as XP Tome's tome: the registry
//! lookups and `Item.Properties` it registers them with, the compiled `use` Pumpkin calls when
//! a player uses one, what that `use` reads and changes (the held stack, the player's
//! experience, sounds, orbs), and the hook at the return of `AnvilMenu.createResult`.

use super::{MODULE, Object, add, argument, constant, together, warn};
use pumpkin_core::{
    block::registry::BlockActionResult,
    entity::{EntityBase, experience_orb::ExperienceOrbEntity, player::Player},
    item::ItemBehaviour,
};
use pumpkin_data::{
    BlockDirection,
    data_component::DataComponent,
    data_component_impl::{ConsumableImpl, ConsumeAnimation, DataComponentImpl, EnchantmentsImpl, FoodImpl, IdOr, SuspiciousStewEffect, SuspiciousStewEffectsImpl, UseRemainderImpl},
    suspicious_effects::get_suspicious_effects,
    item::Item,
    item_registry::ItemRegistration,
    item_stack::ItemStack,
    mod_component::{ModComponentImpl, ModValue},
    sound::{Sound, SoundCategory},
};
use pumpkin_hybrid_compat::aot::general_runtime::{
    read_list,
    double, integer, read_array, read_double, read_integer, read_string, string,
};
use pumpkin_inventory::{anvil::AnvilResultChange, inventory::Inventory as _, player::player_inventory::PlayerInventory, screen_handler::InventoryPlayer};
use pumpkin_util::{Hand, math::{experience::points_in_level, position::BlockPos, vector3::Vector3}};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};

const USE: &str = "(Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/InteractionResult;";

/// Whether `Registry.get(id)` is the value, as up to 1.21.1. Since 1.21.2 it is its holder, in an
/// `Optional` that a bridge makes of the host's answer: both arrive with the same descriptor.
fn gets_values() -> bool {
    super::texts::version() <= pumpkin_util::version::JavaMinecraftVersion::V_1_21
}

/// Whether this is a registry entry's holder. Vanilla's game events are only ever named as one.
fn is_holder(object: Option<&Object>) -> bool {
    match object {
        // A fluid, a level and a dimension type are their own holders.
        Some(Object::Attribute(_) | Object::Effect(_) | Object::World(_) | Object::LevelDimension(_) | Object::Fluid(_) | Object::SetHolder(_) | Object::BlockHolder(_) | Object::ItemHolder(_) | Object::EnchantmentHolder(_) | Object::PlacedHolder(_) | Object::BiomeHolder(_) | Object::Structure(_) | Object::PoiHolder(_) | Object::Holder(_)) => true,
        Some(Object::ServerConstant(class, _)) => class == "net/minecraft/world/level/gameevent/GameEvent",
        _ => false,
    }
}

/// An `Item.Properties` being built: its stack size, key and default mod components.
#[derive(Default, Clone)]
pub(super) struct Properties {
    stack: Option<u8>,
    components: Vec<(DataComponent, ModValue)>,
    food: Option<Food>,
}

/// A `FoodProperties`: what eating the item gives, and what it leaves in the hand.
#[derive(Clone, Copy, Default)]
pub(super) struct Food {
    nutrition: i32,
    saturation: f32,
    always: bool,
    leaves: Option<u16>,
}

/// The engine's components of an item of this food, eaten in vanilla's 1.6 seconds.
fn food_components(food: Food) -> Vec<(DataComponent, Box<dyn DataComponentImpl>)> {
    let consumable = ConsumableImpl::new(1.6, ConsumeAnimation::Eat, IdOr::Id(Sound::EntityGenericEat), true, std::borrow::Cow::Borrowed(&[]));
    let eaten = FoodImpl { nutrition: food.nutrition, saturation: food.saturation, can_always_eat: food.always };
    let mut components: Vec<(DataComponent, Box<dyn DataComponentImpl>)> =
        vec![(DataComponent::Food, Box::new(eaten)), (DataComponent::Consumable, Box::new(consumable))];
    if let Some(left) = food.leaves.and_then(Item::from_id) {
        components.push((DataComponent::UseRemainder, Box::new(UseRemainderImpl { remainder: Some(ItemStack::new(1, left)) })));
    }
    components
}

/// An item of a mod's class: the class, its properties and, once registered, its id and the
/// module's word for it.
struct ModItem {
    class: String,
    properties: Properties,
    registered: Option<(u16, i64)>,
    /// The fields of the mod's item class, as the module's words.
    fields: std::collections::HashMap<String, i64>,
    /// The block a mod's `BlockItem` places.
    block: Option<super::deferred::BlockRef>,
}

static PROPERTIES: Mutex<Vec<Properties>> = Mutex::new(Vec::new());
static ITEMS: Mutex<Vec<ModItem>> = Mutex::new(Vec::new());

/// The stack size of `Item.Properties` (`stacksTo`, else 64), for `deferred`'s items.
pub(super) fn properties_stack(index: usize) -> Option<u8> {
    let properties = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
    Some(properties.get(index)?.stack.unwrap_or(64))
}

/// A mod's item of `class` with the properties at `index` and no block: what a block item of a
/// block Pumpkin could not register becomes.
pub(super) fn plain_item(class: &str, index: usize) -> Option<i64> {
    let properties = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.clone();
    pumpkin_hybrid_compat::aot::general_runtime::retain();
    let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
    items.push(ModItem { class: class.to_owned(), properties, registered: None, fields: Default::default(), block: None });
    Some(add(Object::ModItem(items.len() - 1)))
}

/// The stack size of an item of a mod's class, for `deferred`'s items.
pub(super) fn mod_item_stack(index: usize) -> Option<u8> {
    let items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
    Some(items.get(index)?.properties.stack.unwrap_or(64))
}
/// The feature types a code mod registers, by id: the supplier `MapCodec.unit` was given,
/// which makes the mod's feature object.
pub(super) static CODE_FEATURES: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());
/// One use of a mod item at a time: the module runs one call at a time.
static USES: Mutex<()> = Mutex::new(());

/// The stack in the module's `InteractionResultHolder`.
const LEFT: (&str, &str, &str) = ("pumpkin/codecs/Entities", "left", "(Ljava/lang/Object;)Lnet/minecraft/world/item/ItemStack;");

/// What a compiled `use` returned.
#[derive(Clone)]
pub(super) enum UseResult {
    Pass,
    Success,
    Consume,
    /// `heldItemTransformedTo`: the hand gets this stack.
    Transformed(ItemStack),
}

/// The anvil a hook at `createResult`'s return sees: its two inputs, and what the hook set.
pub(super) struct Anvil {
    inputs: [ItemStack; 2],
    change: AnvilResultChange,
    /// The menu's player (`AnvilMenu.player`), when it is still on the server.
    player: Option<Arc<Player>>,
}

/// The behaviours of the registered mod items, for Pumpkin's item registry.
pub(super) fn behaviours() -> Vec<(u16, Arc<dyn ItemBehaviour>)> {
    ITEMS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let (id, _) = item.registered?;
            Some((
                id,
                Arc::new(CompiledItem { index }) as Arc<dyn ItemBehaviour>,
            ))
        })
        .collect()
}

/// Whether a server object is an instance of a hosted class (a mod's class that extends a
/// server class): only the objects the server made of a mod's class can be.
// shortcut: an item of a subclass of `class` is refused, as the host does not know the mod's
// class hierarchy; upgrade when a mod tests its item's superclass.
pub(super) fn hosted_instance(class: &str, object: &Object) -> Option<i64> {
    match object {
        // The item's hosted class, or one of the JAR's interfaces it implements.
        Object::ModItem(index) => {
            let items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            let made = items.get(*index)?.class.clone();
            drop(items);
            let module = super::MODULE.get()?;
            Some(i64::from(module.hosted_is_a(&made, class)))
        }
        // A mod's block: its class and the class's hierarchy.
        Object::ModBlock(index) => {
            let made = super::deferred::block_class(*index)?;
            let module = super::MODULE.get()?;
            Some(i64::from(module.hosted_is_a(&made, class)))
        }
        // An object of a mod's class over a server class no model serves.
        Object::Hosted(index) => {
            let made = super::hosted_objects::class_of(*index)?;
            Some(i64::from(super::MODULE.get()?.hosted_is_a(&made, class)))
        }
        // A code mod's entrypoint is the loader's object of a hosted class.
        Object::Entrypoint => None,
        // A NeoForge event a mod made of its own subclass (`super::neoforge`).
        Object::NeoEvent(posted) => Some(i64::from(posted.is_a(class))),
        _ => Some(0),
    }
}

/// What mods registered into registries no model serves, by registry: optional key and word.
static MOD_ENTRIES: Mutex<Vec<(String, Option<String>, i64)>> = Mutex::new(Vec::new());

/// A registry's name for as long as the server runs: a mod makes a few of its own.
fn registry_name(id: &str) -> &'static str {
    static NAMES: Mutex<std::collections::BTreeSet<&'static str>> = Mutex::new(std::collections::BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.get(id) {
        return known;
    }
    let name: &'static str = Box::leak(id.to_owned().into_boxed_str());
    names.insert(name);
    name
}

/// The open iterators over registries: their entries and the next position.
static ITERATORS: Mutex<Vec<(Vec<i64>, usize)>> = Mutex::new(Vec::new());

pub(super) fn record_mod_entry(registry: &str, key: Option<String>, word: i64) {
    MOD_ENTRIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((registry.to_owned(), key, word));
}

/// The keys mods registered in the registries no model serves, each with its registry, in order.
pub(in super::super) fn mod_entry_keys() -> Vec<(String, String)> {
    let entries = MOD_ENTRIES.lock().unwrap_or_else(PoisonError::into_inner);
    entries.iter().filter_map(|(registry, key, _)| Some((registry.clone(), key.clone()?))).collect()
}

pub(super) fn lookup_mod_entry(registry: &str, id: &str) -> Option<i64> {
    MOD_ENTRIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find_map(|(other, key, word)| {
            (other == registry && key.as_deref() == Some(id)).then_some(*word)
        })
}

/// An entry of a registry of vanilla's whose class the module compiles: the class registers its
/// own when it first runs, which this makes it do, and an unknown id is the registry's default.
pub(super) fn own_entry(registry: &str, id: &str) -> Option<i64> {
    static ASKED: std::sync::Once = std::sync::Once::new();
    let default = match registry {
        "minecraft:memory_module_type" | "minecraft:sensor_type" => "minecraft:dummy",
        "minecraft:activity" => "minecraft:core",
        "minecraft:schedule" => "minecraft:empty",
        "minecraft:attribute" | "minecraft:mob_effect" => "",
        _ => return None,
    };
    if !super::MODULE.get()?.compiles("net/minecraft/world/entity/ai/memory/MemoryModuleType") {
        return None;
    }
    if !ASKED.is_completed() {
        // Not inside `call_once`: the class's registrations come back to this file.
        ASKED.call_once(|| {});
        super::values::helper("registries", "()V", &[])?;
    }
    lookup_mod_entry(registry, id).or_else(|| lookup_mod_entry(registry, default))
}

pub(super) fn lookup_mod_key(registry: &str, word: i64) -> Option<String> {
    MOD_ENTRIES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find_map(|(other, key, entry_word)| {
            (other == registry && *entry_word == word)
                .then(|| key.clone())
                .flatten()
        })
}

/// Vanilla entry class for unmodelled registries whose entries correspond to static constants.
fn vanilla_constant_class(registry: &str) -> Option<&'static str> {
    Some(match registry {
        "minecraft:activity" => "net/minecraft/world/entity/schedule/Activity",
        "minecraft:memory_module_type" => "net/minecraft/world/entity/ai/memory/MemoryModuleType",
        "minecraft:sensor_type" => "net/minecraft/world/entity/ai/sensing/SensorType",
        "minecraft:villager_profession" => "net/minecraft/world/entity/npc/villager/VillagerProfession",
        _ => return None,
    })
}

/// A registry's entries as the module sees them: vanilla's, then the mods'.
// shortcut: only the items, the villager professions and the creatures' AI are listed; add a registry's vanilla entries when a
// mod iterates it.
fn registry_entries(registry: &str) -> Option<Vec<i64>> {
    const PROFESSIONS: [&str; 15] = [
        "NONE", "ARMORER", "BUTCHER", "CARTOGRAPHER", "CLERIC", "FARMER", "FISHERMAN", "FLETCHER",
        "LEATHERWORKER", "LIBRARIAN", "MASON", "NITWIT", "SHEPHERD", "TOOLSMITH", "WEAPONSMITH",
    ];
    let vanilla: Vec<i64> = match registry {
        // By id, the mods' after vanilla's.
        "minecraft:item" => return Some((0..=u16::MAX).map_while(Item::from_id).map(item_object).collect()),
        "minecraft:villager_profession" => PROFESSIONS
            .iter()
            .map(|name| {
                // The server-side name the API bridge gives 1.21.1's class.
                let class = "net/minecraft/world/entity/npc/villager/VillagerProfession".to_owned();
                let name = (*name).to_owned();
                constant(Object::ServerConstant(class.clone(), name.clone()), move |known| {
                    matches!(known, Object::ServerConstant(c, n) if *c == class && *n == name)
                })
            })
            .collect(),
        // Compiled with the module, whose classes register vanilla's own among the mods'.
        "minecraft:memory_module_type" | "minecraft:sensor_type" | "minecraft:activity" | "minecraft:schedule" => {
            own_entry(registry, "")?;
            Vec::new()
        }
        _ => return None,
    };
    let mods = MOD_ENTRIES.lock().unwrap_or_else(PoisonError::into_inner);
    Some(
        vanilla
            .into_iter()
            .chain(mods.iter().filter(|(other, _, _)| other == registry).map(|(_, _, word)| *word))
            .collect(),
    )
}

/// The class a mod's item was made as.
pub(super) fn item_class(index: usize) -> Option<String> {
    ITEMS.lock().unwrap_or_else(PoisonError::into_inner).get(index).map(|item| item.class.clone())
}

/// The mods' own objects of their registered items, by item id: Java compares items by identity.
static ITEM_WORDS: Mutex<Option<std::collections::HashMap<u16, i64>>> = Mutex::new(None);

fn keep_item_word(id: u16, word: i64) {
    ITEM_WORDS.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(id, word);
}

/// The object of an item, one for each: a code mod's own, or the server's.
pub(super) fn item_object(found: &'static Item) -> i64 {
    let own = ITEM_WORDS.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|words| words.get(&found.id).copied());
    own.unwrap_or_else(|| item(found))
}

/// Whether an entry of a registry is in a tag of it, a data pack's or the server's own.
pub(super) fn tagged(key: pumpkin_data::tag::RegistryKey, id: u16, tag: &str) -> bool {
    // The runtime tag has only what was added to the server's own.
    pumpkin_data::tag::get_tag_ids(key, tag).is_some_and(|ids| ids.contains(&id))
        || pumpkin_data::dynamic_tag::with_ids(key, tag, |ids| ids.contains(&id)).unwrap_or(false)
}

/// The entries of a tag: the server's own, then those a data pack adds.
pub(super) fn tag_members(key: pumpkin_data::tag::RegistryKey, tag: &str) -> Vec<u16> {
    let mut ids = pumpkin_data::tag::get_tag_ids(key, tag).unwrap_or_default().to_vec();
    ids.extend(pumpkin_data::dynamic_tag::with_ids(key, tag, <[u16]>::to_vec).unwrap_or_default());
    ids
}

fn item_tagged(id: u16, tag: &str) -> bool {
    tagged(pumpkin_data::tag::RegistryKey::Item, id, tag)
}

pub(super) fn item_id(object: &Object) -> Option<u16> {
    match object {
        Object::ModItem(index) => ITEMS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(*index)?
            .registered
            .map(|(id, _)| id),
        Object::Item(item) => Some(item.id),
        // A block item: the item Pumpkin linked to its block.
        Object::ModBlockItem(block, _) => pumpkin_data::Block::from_name(block).map(|block| block.item_id).filter(|id| *id != 0),
        _ => None,
    }
}

/// The stack in a player's hand.
pub(super) fn in_hand(player: &Arc<Player>, hand: Hand) -> Object {
    let slot = match hand {
        Hand::Right => player.inventory().get_selected_slot().into(),
        Hand::Left => PlayerInventory::OFF_HAND_SLOT,
    };
    Object::HandStack(player.clone(), slot)
}

/// What `f` reads of the stack an object stands for.
pub(super) fn with_stack<R>(object: &Object, f: impl FnOnce(&ItemStack) -> R) -> Option<R> {
    match object {
        Object::Stack(stack) => Some(f(&stack.borrow())),
        Object::HandStack(player, slot) => Some(f(&player.inventory().get_stack(*slot))),
        _ => None,
    }
}

/// The stack an object stands for, changed by `f`; a hand's stack is written back.
pub(super) fn change_stack<R>(object: &Object, f: impl FnOnce(&mut ItemStack) -> R) -> Option<R> {
    match object {
        Object::Stack(stack) => Some(f(&mut stack.borrow_mut())),
        Object::HandStack(player, slot) => {
            let mut stack = player.inventory().get_stack(*slot);
            let result = f(&mut stack);
            player.inventory().set_stack(*slot, stack);
            Some(result)
        }
        _ => None,
    }
}

fn mod_value(stack: &ItemStack, slot: DataComponent) -> Option<ModValue> {
    stack
        .get_data_component_by_id(slot)?
        .as_any()
        .downcast_ref::<ModComponentImpl>()
        .map(|component| component.value.clone())
}

/// The items of a predicate's set, by id.
pub(super) fn set_items(spec: &ItemPredicateSpec) -> Vec<u16> {
    let key = pumpkin_data::tag::RegistryKey::Item;
    let mut ids: Vec<u16> = spec.items.iter().filter_map(|name| Some(Item::from_registry_key(name)?.id)).collect();
    for tag in &spec.tags {
        ids.extend(tag_members(key, tag));
    }
    // Tags also name items the instance's version has not, whose stacks are empty there.
    ids.retain(|&id| Item::from_id(id).is_some_and(|item| !ItemStack::new(1, item).is_empty()));
    ids
}

/// The module's object for a component value.
fn boxed(slot: DataComponent, value: ModValue) -> Option<i64> {
    Some(match value {
        ModValue::Int(n) => integer(n),
        ModValue::Double(d) => double(d)?,
        ModValue::Unit => constant(Object::UnitValue, |known| {
            matches!(known, Object::UnitValue)
        }),
        ModValue::Data(data) => super::components::object(slot, &data)?,
    })
}

/// A value the module passes for a component of `slot`'s codec.
fn unboxed(slot: DataComponent, word: i64) -> Option<ModValue> {
    if super::components::is_own(slot) {
        return Some(ModValue::Data(super::components::data(slot, word)?.into()));
    }
    if let Some(n) = read_integer(word) {
        return Some(ModValue::Int(n));
    }
    if let Some(d) = read_double(word) {
        return Some(ModValue::Double(d));
    }
    matches!(argument(word)?, Object::UnitValue).then_some(ModValue::Unit)
}

/// `ItemStack.set`: a component as `set_data_component` stores one, by its mod slot.
fn set_component(stack: &mut ItemStack, slot: DataComponent, value: Option<ModValue>) {
    let default = stack
        .item
        .components
        .iter()
        .find(|(id, _)| *id == slot)
        .and_then(|(_, component)| component.as_any().downcast_ref::<ModComponentImpl>())
        .map(|component| component.value.clone());
    match value {
        Some(value) if default.as_ref() == Some(&value) => stack.patch.retain(|(id, _)| *id != slot),
        Some(value) => {
            let component = Some(Box::new(ModComponentImpl { slot, value }) as _);
            match stack.patch.iter_mut().find(|(id, _)| *id == slot) {
                Some((_, existing)) => *existing = component,
                None => stack.patch.push((slot, component)),
            }
        }
        None if default.is_some() => stack.remove_data_component(slot),
        None => stack.patch.retain(|(id, _)| *id != slot),
    }
}

fn player(object: Option<Object>) -> Option<Arc<Player>> {
    match object? {
        Object::Player(player) => Some(player),
        _ => None,
    }
}

fn float(word: i64) -> f32 {
    f32::from_bits(word as u32)
}

fn sound(name: &str) -> Option<i64> {
    let sound = Sound::from_name(name)?;
    Some(constant(
        Object::Sound(sound),
        |known| matches!(known, Object::Sound(other) if *other == sound),
    ))
}

/// The server's side of the item calls; `None` when the slot is not one of them, or its
/// objects are not the items' (a dimension's `ResourceKey`), so another part serves it.
/// An item, one handle for each, as Java's identity.
fn item(found: &'static pumpkin_data::item::Item) -> i64 {
    constant(Object::Item(found), |known| matches!(known, Object::Item(other) if other.id == found.id))
}

/// Built `ItemPredicate` specification: item keys and item tag locations (empty = wildcard).
#[derive(Clone, Default)]
pub(super) struct ItemPredicateSpec {
    pub items: Vec<String>,
    pub tags: Vec<String>,
}

pub(super) fn normalize_id(key: &str) -> String {
    if key.contains(':') {
        key.to_owned()
    } else {
        format!("minecraft:{key}")
    }
}

fn apply_function(fn_word: i64, arg: i64) -> Option<i64> {
    let module = MODULE.get()?;
    let result = module.run_lambda(fn_word, &[arg]).or_else(|| {
        let (class, _) = module.class_of(fn_word)?;
        let descriptor = "(Ljava/lang/Object;)Ljava/lang/Object;";
        module
            .has(class, "apply", descriptor)
            .then(|| module.call(class, "apply", descriptor, &[fn_word, arg]))
    })?;
    match result {
        Ok((0, word)) => Some(word),
        _ => None,
    }
}

/// The key of a vanilla registry by its field in `Registries`.
fn registry_of(field: &str) -> Option<&'static str> {
    Some(match field.strip_prefix("static.")? {
        "BLOCK" => "minecraft:block",
        "ITEM" => "minecraft:item",
        "FLUID" => "minecraft:fluid",
        "ENTITY_TYPE" => "minecraft:entity_type",
        "BIOME" => "minecraft:worldgen/biome",
        "FEATURE" | "FEATURE_TYPE" => "minecraft:worldgen/feature",
        "CONFIGURED_FEATURE" => "minecraft:worldgen/configured_feature",
        "PLACED_FEATURE" => "minecraft:worldgen/placed_feature",
        "STRUCTURE" => "minecraft:worldgen/structure",
        "DIMENSION_TYPE" => "minecraft:dimension_type",
        "DIMENSION" => "minecraft:dimension",
        "LEVEL_STEM" => "minecraft:dimension",
        "ENCHANTMENT" => "minecraft:enchantment",
        "BLOCK_ENTITY_TYPE" => "minecraft:block_entity_type",
        "CREATIVE_MODE_TAB" => "minecraft:creative_mode_tab",
        "MENU" => "minecraft:menu",
        "SOUND_EVENT" => "minecraft:sound_event",
        "MOB_EFFECT" => "minecraft:mob_effect",
        "ATTRIBUTE" => "minecraft:attribute",
        "RECIPE_SERIALIZER" => "minecraft:recipe_serializer",
        "RECIPE_TYPE" => "minecraft:recipe_type",
        "PARTICLE_TYPE" => "minecraft:particle_type",
        "CUSTOM_STAT" => "minecraft:custom_stat",
        "STAT_TYPE" => "minecraft:stat_type",
        "TRIGGER_TYPES" => "minecraft:trigger_type",
        "POINT_OF_INTEREST_TYPE" => "minecraft:point_of_interest_type",
        "VILLAGER_PROFESSION" => "minecraft:villager_profession",
        "LOOT_CONDITION_TYPE" => "minecraft:loot_condition_type",
        "LOOT_FUNCTION_TYPE" => "minecraft:loot_function_type",
        "LOOT_POOL_ENTRY_TYPE" => "minecraft:loot_pool_entry_type",
        "COMMAND_ARGUMENT_TYPE" => "minecraft:command_argument_type",
        "POTION" => "minecraft:potion",
        "GAME_EVENT" => "minecraft:game_event",
        "ARMOR_MATERIAL" => "minecraft:armor_material",
        "SENSOR_TYPE" => "minecraft:sensor_type",
        "MEMORY_MODULE_TYPE" => "minecraft:memory_module_type",
        "ACTIVITY" => "minecraft:activity",
        "SCHEDULE" => "minecraft:schedule",
        "BLOCK_PREDICATE_TYPE" => "minecraft:block_predicate_type",
        "PLACEMENT_MODIFIER_TYPE" => "minecraft:worldgen/placement_modifier_type",
        "STRUCTURE_TYPE" => "minecraft:worldgen/structure_type",
        "STRUCTURE_PIECE" => "minecraft:worldgen/structure_piece",
        "STRUCTURE_PROCESSOR" => "minecraft:worldgen/structure_processor",
        "TRIGGER_TYPE" => "minecraft:trigger_type",
        "ROOT_REGISTRY_NAME" => return None,
        // The rest are named as their field, as vanilla's `Registries` keys are
        // (`ENTITY_SUB_PREDICATE_TYPE` is `minecraft:entity_sub_predicate_type`).
        other => {
            static NAMED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
            let key = format!("minecraft:{}", other.to_ascii_lowercase());
            let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
            match named.iter().find(|known| **known == key) {
                Some(known) => known,
                None => {
                    let leaked: &'static str = Box::leak(key.into_boxed_str());
                    named.push(leaked);
                    leaked
                }
            }
        }
    })
}

#[allow(clippy::too_many_lines)]
pub(super) fn serve(
    (full_class, class, name, descriptor): (&str, &str, &str, &str),
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let first = || argument(arguments.first().copied().unwrap_or(0));
    let answer = match (class, name) {
        // The registries and the keys XP Tome looks them up with.
        ("Registries", "static.ITEM") => {
            Some(constant(Object::RegistryKey("minecraft:item"), |known| {
                matches!(known, Object::RegistryKey("minecraft:item"))
            }))
        }
        ("Registries", "static.DATA_COMPONENT_TYPE") => Some(constant(
            Object::RegistryKey("minecraft:data_component_type"),
            |known| matches!(known, Object::RegistryKey("minecraft:data_component_type")),
        )),
        ("Registries", _) if registry_of(name).is_some() => {
            let registry = registry_of(name)?;
            Some(constant(Object::RegistryKey(registry), |known| {
                matches!(known, Object::RegistryKey(other) if *other == registry)
            }))
        }
        // A tag's key: its registry and its identifier.
        ("TagKey", "create") => match (first(), argument(arguments[1])) {
            (Some(Object::RegistryKey(registry)), Some(Object::Identifier(id))) => {
                Some(add(Object::Tag(registry, id)))
            }
            _ => None,
        },
        ("TagKey", "location") => match this? {
            Object::Tag(_, id) => Some(add(Object::Identifier(id))),
            _ => None,
        },
        ("TagKey", "registry") => match this? {
            Object::Tag(registry, _) => Some(constant(Object::RegistryKey(registry), |known| {
                matches!(known, Object::RegistryKey(other) if *other == registry)
            })),
            _ => None,
        },
        ("TagKey", "instanceof") => Some(matches!(this, Some(Object::Tag(..))).into()),
        ("ItemStack", "instanceof") => {
            Some(matches!(this, Some(Object::Stack(_) | Object::HandStack(..))).into())
        }
        // A vanilla registry by its field, as `Registries` names its key.
        ("BuiltInRegistries", _) if name != "static.REGISTRY" && registry_of(name).is_some() => {
            let registry = registry_of(name)?;
            Some(constant(Object::BuiltInRegistry(registry), |known| {
                matches!(known, Object::BuiltInRegistry(other) if *other == registry)
            }))
        }
        ("Registry", "key") => match this? {
            Object::BuiltInRegistry(registry) => Some(constant(Object::RegistryKey(registry), |known| {
                matches!(known, Object::RegistryKey(other) if *other == registry)
            })),
            _ => None,
        },
        ("Registry", "getValueOrThrow")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:root"))) =>
        {
            match first() {
                Some(Object::RegistryKey(registry)) => Some(constant(
                    Object::BuiltInRegistry(registry),
                    |known| matches!(known, Object::BuiltInRegistry(other) if *other == registry),
                )),
                _ => None,
            }
        }
        // `MapCodec.unit(supplier)`: a feature type's codec, which makes the mod's feature.
        ("MapCodec", "unit") if descriptor.starts_with("(Ljava/util/function/Supplier;)") => {
            Some(add(Object::UnitCodec(arguments[0])))
        }
        // `Registry.register(BuiltInRegistries.FEATURE_TYPE, id, codec)`: the type's id reads as
        // the mod's in its configured features.
        ("Registry", "register")
            if arguments.len() == 3
                && matches!(first(), Some(Object::BuiltInRegistry("minecraft:worldgen/feature"))) =>
        {
            match (argument(arguments[1]), argument(arguments[2])) {
                (Some(Object::Identifier(id)), Some(Object::UnitCodec(supplier))) => {
                    pumpkin_hybrid_compat::aot::general_runtime::retain();
                    CODE_FEATURES
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((id, supplier));
                    Some(arguments[2])
                }
                _ => None,
            }
        }
        ("BuiltInRegistries", "static.REGISTRY") => Some(constant(
            Object::BuiltInRegistry("minecraft:root"),
            |known| matches!(known, Object::BuiltInRegistry("minecraft:root")),
        )),
        // `BuiltInRegistries.REGISTRY.get(key)`, which a bridge wraps in an `Optional`.
        ("Registry", "get") if matches!(this, Some(Object::BuiltInRegistry("minecraft:root"))) => {
            match first() {
                Some(Object::RegistryKey(registry)) => Some(add(Object::Holder(registry))),
                _ => Some(0),
            }
        }
        // `RegistryAccess.lookup(key)` / `RegistryAccess$Frozen.registryOrThrow(key)` / `HolderLookup$Provider.lookup(key)`:
        // the registries the server serves.
        ("RegistryAccess" | "RegistryAccess$Frozen" | "HolderLookup$Provider", "lookup")
            if matches!(this, Some(Object::RegistryAccess)) =>
        {
            match first()? {
                Object::RegistryKey(registry) => Some(constant(
                    Object::BuiltInRegistry(registry),
                    |known| matches!(known, Object::BuiltInRegistry(other) if *other == registry),
                )),
                _ => None,
            }
        }
        ("HolderLookup$RegistryLookup" | "HolderGetter", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::BuiltInRegistry(_)))))
        }
        ("RegistryAccess" | "RegistryAccess$Frozen", "registryOrThrow" | "lookupOrThrow")
            if matches!(this, Some(Object::RegistryAccess)) =>
        {
            match first()? {
                Object::RegistryKey(registry) => Some(constant(
                    Object::BuiltInRegistry(registry),
                    |known| matches!(known, Object::BuiltInRegistry(other) if *other == registry),
                )),
                _ => None,
            }
        }
        // `ProcessorLists.*` built-in resource keys (`MOSSIFY_10_PERCENT`, `EMPTY`, etc.).
        ("ProcessorLists", field) if field.starts_with("static.") => Some(add(Object::ResourceKey(
            format!("minecraft:{}", field[7..].to_ascii_lowercase()),
        ))),
        ("Registry" | "DefaultedRegistry", "getHolder" | "getHolderOrThrow")
            if matches!(
                this,
                Some(Object::BuiltInRegistry(
                    "minecraft:processor_list" | "minecraft:worldgen/processor_list"
                ))
            ) =>
        {
            let Some(Object::ResourceKey(list) | Object::Identifier(list)) = first() else { return Some(None) };
            Some(super::features::processors(list))
        }
        ("Registry" | "DefaultedRegistry", "getHolder" | "get" | "getOptional")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:worldgen/configured_feature"))) =>
        {
            let Some(Object::ResourceKey(id) | Object::Identifier(id)) = first() else { return Some(None) };
            Some(super::features::configured(&id))
        }
        // A template pool, to whose list of buildings a mod adds its own as the server starts.
        ("Registry" | "DefaultedRegistry", "get" | "getValue")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:template_pool" | "minecraft:worldgen/template_pool")))
                && descriptor.ends_with(")Ljava/lang/Object;") =>
        {
            let Some(Object::ResourceKey(pool) | Object::Identifier(pool)) = first() else { return Some(None) };
            Some(super::features::pool(pool))
        }
        ("Registry" | "DefaultedRegistry", "get" | "getOptional" | "getValue" | "getHolder")
            if matches!(
                this,
                Some(Object::BuiltInRegistry(
                    "minecraft:template_pool"
                        | "minecraft:worldgen/template_pool"
                        | "minecraft:processor_list"
                        | "minecraft:worldgen/processor_list"
                ))
            ) =>
        {
            Some(0)
        }
        ("Registry" | "DefaultedRegistry", "wrapAsHolder")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:item" | "minecraft:block"))) =>
        {
            match first()? {
                object @ (Object::Block(_) | Object::ModBlock(_)) => {
                    super::deferred::block_of(&object).map(|block| add(Object::BlockHolder(block)))
                }
                object => item_id(&object).map(|_| add(Object::ItemHolder(arguments[0]))),
            }
        }
        ("Registry" | "DefaultedRegistry", "wrapAsHolder")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:worldgen/biome"))) =>
        {
            let Some(Object::Biome(id)) = first() else { return None };
            Some(add(Object::BiomeHolder(id)))
        }
        ("Registry" | "DefaultedRegistry", "wrapAsHolder")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:fluid"))) && matches!(first(), Some(Object::Fluid(_))) =>
        {
            Some(arguments[0])
        }
        ("Holder" | "Holder$Reference", "value" | "unwrapKey" | "key" | "is" | "getRegisteredName")
            if matches!(this, Some(Object::Fluid(_))) =>
        {
            let Some(Object::Fluid(fluid)) = this else { return None };
            let key = format!("minecraft:{}", fluid.name.trim_start_matches("minecraft:"));
            Some(match name {
                "value" => add(Object::Fluid(fluid)),
                "unwrapKey" | "key" => add(Object::ResourceKey(key)),
                "getRegisteredName" => string(&key),
                _ => match first()? {
                    Object::Tag("minecraft:fluid", tag) => tagged(pumpkin_data::tag::RegistryKey::Fluid, fluid.id, &tag).into(),
                    Object::ResourceKey(other) | Object::Identifier(other) => (other == key).into(),
                    _ => return None,
                },
            })
        }
        ("Registry" | "DefaultedRegistry", "getTagOrEmpty")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:item"))) =>
        {
            let Some(Object::Tag("minecraft:item", tag)) = first() else { return None };
            let ids = tag_members(pumpkin_data::tag::RegistryKey::Item, &tag);
            let holders = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
            for item in ids.into_iter().filter_map(Item::from_id) {
                pumpkin_hybrid_compat::aot::general_runtime::list_push(holders, add(Object::ItemHolder(item_object(item))))?;
            }
            Some(holders)
        }
        // The biomes' holders, in id order, which a bridge makes a stream.
        ("Registry", "holders") if matches!(this, Some(Object::BuiltInRegistry("minecraft:worldgen/biome"))) => {
            let holders: Vec<i64> = (0..=u8::MAX)
                .filter(|&id| pumpkin_data::biome_registry::by_id(id).is_some())
                .map(|id| add(Object::BiomeHolder(id)))
                .collect();
            Some(pumpkin_hybrid_compat::aot::general_runtime::object_array(&holders))
        }
        ("Holder" | "Holder$Reference", "unwrapKey" | "key") if matches!(this, Some(Object::BiomeHolder(_))) => {
            let Some(Object::BiomeHolder(id)) = this else { return None };
            let biome = pumpkin_data::biome_registry::by_id(id)?.registry_id;
            let key = if biome.contains(':') { biome.to_owned() } else { format!("minecraft:{biome}") };
            Some(add(Object::ResourceKey(key)))
        }
        // The biome registry's keys, in id order, as a list of the module's, which
        // `Holders.keySet` makes the registry's key set.
        ("Registry", "registryKeyList")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:worldgen/biome"))) =>
        {
            (|| {
                let list = pumpkin_hybrid_compat::aot::general_runtime::array_list()?;
                for id in 0..=u8::MAX {
                    if let Some(biome) = pumpkin_data::biome_registry::by_id(id) {
                        let key = if biome.registry_id.contains(':') {
                            biome.registry_id.to_owned()
                        } else {
                            format!("minecraft:{}", biome.registry_id)
                        };
                        pumpkin_hybrid_compat::aot::general_runtime::list_push(list, add(Object::ResourceKey(key)))?;
                    }
                }
                Some(list)
            })()
        }
        // A biome tag: its biomes, as a holder set.
        ("Registry" | "DefaultedRegistry", "get")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:worldgen/biome"))) =>
        {
            match first()? {
                Object::Tag("minecraft:worldgen/biome", tag) => Some(
                    pumpkin_data::biome_tags::get(&tag).map_or(0, |found| {
                        add(Object::BiomeTag(std::rc::Rc::new(found.ids.iter().filter_map(|&id| u8::try_from(id).ok()).collect())))
                    }),
                ),
                _ => None,
            }
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "size")
            if matches!(this, Some(Object::BiomeTag(_))) =>
        {
            let Some(Object::BiomeTag(ids)) = this else { return None };
            Some(ids.len() as i64)
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "get")
            if matches!(this, Some(Object::BiomeTag(_))) =>
        {
            let Some(Object::BiomeTag(ids)) = this else { return None };
            Some(add(Object::BiomeHolder(*ids.get(usize::try_from(arguments[0]).ok()?)?)))
        }
        ("Holder" | "Holder$Reference", "value") if matches!(this, Some(Object::BiomeHolder(_))) => {
            let Some(Object::BiomeHolder(id)) = this else { return None };
            Some(add(Object::Biome(id)))
        }
        ("Holder" | "Holder$Reference", "isBound") if matches!(this, Some(Object::BiomeHolder(_))) => {
            Some(1)
        }
        // A block tag of the server's or a datapack's: `Registry.get(tagKey)`, which a bridge
        // wraps in an `Optional`, empty for a tag nobody defines; and a block by its id.
        ("Registry" | "DefaultedRegistry", "get")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:block"))) =>
        {
            match first()? {
                // `get(id)`: the block's holder, which the bridge wraps in an `Optional`, empty
                // for an id the registry lacks.
                Object::Identifier(id) => {
                    let found = <&'static pumpkin_data::Block as pumpkin_util::resource_location::FromResourceLocation>::from_resource_location(&id.into());
                    if gets_values() {
                        Some(found.map_or(0, super::block))
                    } else {
                        Some(found.map_or(0, |found| add(Object::BlockHolder(found))))
                    }
                }
                Object::Tag("minecraft:block", tag) => {
                    let key = pumpkin_data::tag::RegistryKey::Block;
                    let ids = pumpkin_data::dynamic_tag::with_ids(key, &tag, <[u16]>::to_vec)
                        .or_else(|| pumpkin_data::tag::get_tag_ids(key, &tag).map(<[u16]>::to_vec));
                    Some(ids.map_or(0, |ids| add(Object::BlockTag(std::rc::Rc::new(ids)))))
                }
                _ => None,
            }
        }
        // The block registry by key, as a `DefaultedRegistry`: air for a key it lacks.
        ("Registry" | "DefaultedRegistry", "containsKey" | "getValue")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:block"))) =>
        {
            let Some(Object::Identifier(id)) = first() else { return Some(None) };
            let found = <&'static pumpkin_data::Block as pumpkin_util::resource_location::FromResourceLocation>::from_resource_location(&id.clone().into());
            Some(match (name, found) {
                ("containsKey", found) => i64::from(found.is_some()),
                (_, Some(found)) => super::block(found),
                (_, None) => super::block(&pumpkin_data::Block::AIR),
            })
        }
        // The fluid registry by key: empty for a key it lacks.
        ("Registry" | "DefaultedRegistry", "containsKey" | "getValue" | "getKey")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:fluid"))) =>
        {
            use pumpkin_data::fluid::Fluid;
            use pumpkin_util::resource_location::{FromResourceLocation, ToResourceLocation};
            let fluid = |found: &'static Fluid| {
                constant(Object::Fluid(found), |known| matches!(known, Object::Fluid(other) if other.id == found.id))
            };
            if name == "getKey" {
                let Some(Object::Fluid(found)) = first() else { return Some(None) };
                return Some(Some(add(Object::Identifier(found.to_resource_location()))));
            }
            let Some(Object::Identifier(id)) = first() else { return Some(None) };
            let found = <&'static Fluid>::from_resource_location(&id);
            Some(match (name, found) {
                ("containsKey", found) => i64::from(found.is_some()),
                (_, found) => fluid(found.unwrap_or(&Fluid::EMPTY)),
            })
        }
        ("Registry" | "DefaultedRegistry", "getOptional")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:item"))) =>
        {
            let Some(Object::Identifier(id)) = first() else { return Some(None) };
            Some(
                Item::from_registry_key(&id)
                    .map(item_object)
                    .or_else(|| lookup_mod_entry("minecraft:item", &id))
                    .unwrap_or(0),
            )
        }
        // The item registry by key: air for a key it lacks.
        ("Registry" | "DefaultedRegistry", "containsKey" | "getValue")
        | ("Registry" | "DefaultedRegistry", "get")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:item")))
                && (name != "get" || descriptor == "(Lnet/minecraft/resources/Identifier;)Ljava/lang/Object;") =>
        {
            let found = match first() {
                Some(Object::Identifier(id)) => pumpkin_data::item::Item::from_registry_key(&id),
                None if arguments.first() == Some(&0) => None,
                _ => return Some(None),
            };
            if name == "get" && !gets_values() {
                return Some(Some(found.map_or(0, |found| add(Object::ItemHolder(item_object(found))))));
            }
            Some(match (name, found) {
                ("containsKey", found) => i64::from(found.is_some()),
                (_, found) => item_object(found.unwrap_or(&pumpkin_data::item::Item::AIR)),
            })
        }
        ("Registry" | "DefaultedRegistry", "getKey")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:item"))) =>
        {
            let Some(found) = first().and_then(|object| item_id(&object)).and_then(Item::from_id) else { return Some(None) };
            let key = found.registry_key;
            let id = if key.contains(':') { key.to_owned() } else { format!("minecraft:{key}") };
            Some(add(Object::Identifier(id)))
        }
        ("Registry" | "DefaultedRegistry", "getKey")
            if matches!(this, Some(Object::BuiltInRegistry("minecraft:block"))) =>
        {
            let Some(found) = first().and_then(|object| super::deferred::block_of(&object)) else { return Some(None) };
            let id = <&'static pumpkin_data::Block as pumpkin_util::resource_location::ToResourceLocation>::to_resource_location(&found);
            Some(add(Object::Identifier(id.to_string())))
        }
        // Unmodelled registries (`minecraft:activity`, `memory_module_type`, `sensor_type`, ...):
        // return mod-registered objects by key, or vanilla constants by `minecraft:<path>`.
        ("Registry" | "DefaultedRegistry", "get" | "getValue" | "getOptional" | "getKey" | "containsKey")
            if matches!(this, Some(Object::BuiltInRegistry(registry)) if !matches!(
                registry,
                "minecraft:root"
                    | "minecraft:block"
                    | "minecraft:item"
                    | "minecraft:fluid"
                    | "minecraft:worldgen/biome"
                    | "minecraft:template_pool"
                    | "minecraft:worldgen/template_pool"
                    | "minecraft:processor_list"
                    | "minecraft:worldgen/processor_list"
            )) && (name != "get" || descriptor != "(Lnet/minecraft/resources/Identifier;)Ljava/util/Optional;") =>
        {
            let Some(Object::BuiltInRegistry(registry)) = this else { return None };
            if name == "getKey" {
                let word = arguments.first().copied().unwrap_or(0);
                if let Some(key) = lookup_mod_key(registry, word) {
                    return Some(Some(add(Object::Identifier(key))));
                }
                if let Some(Object::Activity(name)) = argument(word) {
                    return Some(Some(add(Object::Identifier(format!("minecraft:{name}")))));
                }
                if let Some(Object::SoundEvent(id)) = argument(word) {
                    return Some(Some(add(Object::Identifier(id))));
                }
                if let Some(Object::ServerConstant(_, const_name)) = argument(word) {
                    return Some(Some(add(Object::Identifier(format!(
                        "minecraft:{}",
                        const_name.to_ascii_lowercase()
                    )))));
                }
                return Some(None);
            }
            let Some(Object::Identifier(id)) = first() else { return Some(None) };
            if name == "containsKey" {
                // `own_entry` answers its default for an id it lacks.
                let known = lookup_mod_entry(registry, &id).is_some()
                    || own_entry(registry, &id).is_some() && lookup_mod_entry(registry, &id).is_some();
                return Some(Some(known.into()));
            }
            if let Some(word) = lookup_mod_entry(registry, &id).or_else(|| own_entry(registry, &id)) {
                return Some(Some(word));
            }
            if let Some(path) = id.strip_prefix("minecraft:") {
                if let Some(const_class) = vanilla_constant_class(registry) {
                    let const_name = path.to_ascii_uppercase();
                    return Some(Some(constant(
                        Object::ServerConstant(const_class.to_owned(), const_name.clone()),
                        move |known| {
                            matches!(known, Object::ServerConstant(c, n) if c == const_class && *n == const_name)
                        },
                    )));
                }
                if registry == "minecraft:sound_event" {
                    return Some(Some(add(Object::SoundEvent(id))));
                }
                if matches!(registry, "minecraft:particle_type" | "minecraft:mob_effect") {
                    return Some(Some(add(Object::Inert)));
                }
            }
            Some(0)
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "size")
            if matches!(this, Some(Object::BlockTag(_))) =>
        {
            match this? {
                Object::BlockTag(ids) => Some(ids.len() as i64),
                _ => None,
            }
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "get")
            if matches!(this, Some(Object::BlockTag(_))) =>
        {
            match this? {
            Object::BlockTag(ids) => {
                let id = *ids.get(usize::try_from(arguments[0]).ok()?)?;
                let id = pumpkin_data::BlockId::from_raw(id)?;
                Some(add(Object::BlockHolder(pumpkin_data::Block::from_id(id))))
            }
            _ => None,
            }
        }
        ("HolderSet" | "HolderSet$Named", "instanceof") if !matches!(this, Some(Object::ItemSet(_))) => {
            Some(matches!(this, Some(Object::BlockTag(_) | Object::FeatureSet(_) | Object::BiomeTag(_))).into())
        }
        ("Holder", "instanceof") if !matches!(this, Some(Object::FeaturePart(_))) => Some(
            is_holder(this.as_ref()).into(),
        ),
        ("Holder" | "Holder$Reference", "value") if matches!(this, Some(Object::BlockHolder(_))) => {
            let Some(Object::BlockHolder(found)) = this else { return None };
            Some(super::block(found))
        }
        ("Holder" | "Holder$Reference", "unwrapKey" | "key" | "is" | "getRegisteredName")
            if matches!(this, Some(Object::BlockHolder(_))) =>
        {
            let Some(Object::BlockHolder(block)) = this else { return None };
            let key = if block.name.contains(':') { block.name.to_owned() } else { format!("minecraft:{}", block.name) };
            Some(match name {
                "unwrapKey" | "key" => add(Object::ResourceKey(key)),
                "getRegisteredName" => string(&key),
                _ => match first()? {
                    Object::Tag("minecraft:block", tag) => tagged(pumpkin_data::tag::RegistryKey::Block, block.id.as_u16(), &tag).into(),
                    Object::ResourceKey(other) | Object::Identifier(other) => (other == key).into(),
                    _ => return None,
                },
            })
        }
        ("Holder" | "Holder$Reference", "isBound") if matches!(this, Some(Object::BlockHolder(_))) => {
            Some(1)
        }
        ("Holder$Reference", "value") if !matches!(this, Some(Object::SetHolder(_) | Object::FeaturePart(_))) => match this? {
            Object::Holder(registry) => Some(constant(
                Object::BuiltInRegistry(registry),
                |known| matches!(known, Object::BuiltInRegistry(other) if *other == registry),
            )),
            _ => None,
        },
        ("Holder$Reference", "instanceof") if !matches!(this, Some(Object::SetHolder(_) | Object::FeaturePart(_))) => Some(
            is_holder(this.as_ref()).into(),
        ),
        // Iterating a registry: vanilla's entries, then what mods registered into it.
        ("Iterable", "iterator") if matches!(this, Some(Object::BuiltInRegistry(_))) => {
            let Some(Object::BuiltInRegistry(registry)) = this else { return None };
            let entries = registry_entries(registry)?;
            let mut iterators = ITERATORS.lock().unwrap_or_else(PoisonError::into_inner);
            iterators.push((entries, 0));
            Some(add(Object::HostIterator(iterators.len() - 1)))
        }
        ("Iterator", "hasNext" | "next") if matches!(this, Some(Object::HostIterator(_))) => {
            let Some(Object::HostIterator(index)) = this else { return None };
            let mut iterators = ITERATORS.lock().unwrap_or_else(PoisonError::into_inner);
            let (entries, at) = iterators.get_mut(index)?;
            if name == "hasNext" {
                Some(i64::from(*at < entries.len()))
            } else {
                let next = *entries.get(*at)?;
                *at += 1;
                Some(next)
            }
        }
        ("Registry", "instanceof") => Some(matches!(this, Some(Object::BuiltInRegistry(_))).into()),
        // A registry of the mod's own: its key, then the registry, whose entries are `MOD_ENTRIES`.
        ("ResourceKey", "createRegistryKey") => match first()? {
            Object::Identifier(id) => {
                let registry = registry_name(&id);
                Some(constant(Object::RegistryKey(registry), |known| {
                    matches!(known, Object::RegistryKey(other) if *other == registry)
                }))
            }
            _ => None,
        },
        ("MappedRegistry", "<init>") => match first()? {
            Object::RegistryKey(registry) => Some(constant(Object::BuiltInRegistry(registry), |known| {
                matches!(known, Object::BuiltInRegistry(other) if *other == registry)
            })),
            _ => None,
        },
        ("ResourceKey", "create") => match (first(), argument(arguments[1])) {
            (Some(Object::RegistryKey(_)), Some(Object::Identifier(id))) => {
                Some(add(Object::ResourceKey(id)))
            }
            _ => None,
        },
        ("ResourceKey", "instanceof") => Some(matches!(this, Some(Object::ResourceKey(_) | Object::RegistryKey(_))).into()),
        ("ResourceKey", "identifier") => match this? {
            Object::ResourceKey(id) => Some(add(Object::Identifier(id))),
            Object::RegistryKey(registry) => Some(add(Object::Identifier(registry.to_owned()))),
            _ => None,
        },
        ("Identifier", "instanceof") => Some(matches!(this, Some(Object::Identifier(_))).into()),
        ("Identifier", "<init>") if arguments.len() == 2 => (|| {
            let (ns, path) = (read_string(arguments[0])?, read_string(arguments[1])?);
            Some(add(Object::Identifier(format!("{ns}:{path}"))))
        })(),
        ("Identifier", "withDefaultNamespace") => (|| {
            let path = read_string(arguments.first().copied().unwrap_or(0))?;
            Some(add(Object::Identifier(format!("minecraft:{path}"))))
        })(),
        ("Identifier", "tryBySeparator") if arguments.len() >= 2 => (|| {
            let text = read_string(arguments[0])?;
            let sep = char::from_u32(arguments[1] as u32)?;
            let id = match text.split_once(sep) {
                Some((ns, path)) => format!("{ns}:{path}"),
                None => format!("minecraft:{text}"),
            };
            Some(add(Object::Identifier(id)))
        })(),
        ("Identifier", "toLanguageKey") => match this? {
            Object::Identifier(id) => {
                let (ns, path) = id.split_once(':').unwrap_or(("minecraft", &id));
                let key = match arguments.len() {
                    0 => format!("{ns}.{path}"),
                    1 => format!("{}.{ns}.{path}", read_string(arguments[0])?),
                    _ => format!(
                        "{}.{ns}.{path}.{}",
                        read_string(arguments[0])?,
                        read_string(arguments[1])?
                    ),
                };
                Some(string(&key))
            }
            _ => None,
        },
        ("Identifier", "getNamespace") => match this? {
            Object::Identifier(id) => Some(string(id.split_once(':').map_or("minecraft", |(namespace, _)| namespace))),
            _ => None,
        },
        ("Identifier", "getPath") => match this? {
            Object::Identifier(id) => Some(string(id.split_once(':').map_or(&*id, |(_, p)| p))),
            _ => None,
        },
        // `Item.Properties` and the items of the mod's classes.
        ("Item$Properties", "<init>") => {
            let mut properties = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
            properties.push(Properties::default());
            let index = properties.len() - 1;
            drop(properties);
            Some(add(Object::ItemProperties(index)))
        }
        ("Item$Properties", "instanceof") => {
            Some(matches!(this, Some(Object::ItemProperties(_))).into())
        }
        // `durability(n)`: one per stack, `n` uses, undamaged, as vanilla's.
        ("Item$Properties", "durability") if matches!(this, Some(Object::ItemProperties(_))) => {
            let Some(Object::ItemProperties(index)) = this else { return None };
            let uses = i32::try_from(arguments[0]).ok()?;
            let mut all = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
            let properties = all.get_mut(index)?;
            properties.stack = Some(1);
            for (slot, value) in [(DataComponent::MaxDamage, uses), (DataComponent::Damage, 0)] {
                properties.components.retain(|(other, _)| *other != slot);
                properties.components.push((slot, ModValue::Int(value)));
            }
            drop(all);
            Some(add(Object::ItemProperties(index)))
        }
        // A food's properties, each step of its builder a copy.
        ("FoodProperties$Builder", "<init>") => Some(add(Object::Food(Food::default()))),
        ("FoodProperties$Builder", _) if matches!(this, Some(Object::Food(_))) => {
            let Some(Object::Food(mut food)) = this else { return None };
            match name {
                "nutrition" => food.nutrition = arguments[0] as i32,
                "saturationModifier" => food.saturation = f32::from_bits(arguments[0] as u32),
                "alwaysEdible" => food.always = true,
                "usingConvertsTo" => food.leaves = Some(item_id(&argument(arguments[0])?)?),
                "build" => food.saturation *= food.nutrition as f32 * 2.0,
                // shortcut: the effects 1.21.1's foods give are not kept; add them to the
                // consumable when a mod's food has one.
                _ => {}
            }
            Some(add(Object::Food(food)))
        }
        ("FoodProperties", "instanceof") if matches!(this, Some(Object::Food(_))) => Some(1),
        ("FoodProperties", "nutrition") => match this? {
            Object::Food(food) => Some(food.nutrition.into()),
            _ => None,
        },
        ("FoodProperties", "saturation") => match this? {
            Object::Food(food) => Some(food.saturation.to_bits().into()),
            _ => None,
        },
        ("Item$Properties", "food") if matches!(this, Some(Object::ItemProperties(_))) => {
            let (Some(Object::ItemProperties(index)), Some(Object::Food(food))) = (this, first()) else { return None };
            PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.food = Some(food);
            Some(add(Object::ItemProperties(index)))
        }
        // shortcut: not kept; what crafting leaves of the item needs its recipe remainder.
        ("Item$Properties", "craftRemainder") if matches!(this, Some(Object::ItemProperties(_))) => {
            let Some(Object::ItemProperties(index)) = this else { return None };
            Some(add(Object::ItemProperties(index)))
        }
        // Minecraft's own `Item.finishUsingItem`: the engine eats a food once the mod's returns.
        // The engine puts the block, or does nothing, once the mod's returns.
        ("Item" | "BlockItem", "super.useOn") => super::values::helper("pass", "(Z)Ljava/lang/Object;", &[0]),
        ("Item", "super.finishUsingItem") => {
            EATS.set(true);
            Some(arguments[0])
        }
        // What the item's name looks like and whether lava burns it as an item entity.
        // shortcut: not kept; the modded client draws the rarity from its own item. Keep
        // `fireResistant` when Pumpkin's item entities read a mod item's components.
        ("Item$Properties", "rarity" | "fireResistant") if matches!(this, Some(Object::ItemProperties(_))) => {
            let Some(Object::ItemProperties(index)) = this else { return None };
            Some(add(Object::ItemProperties(index)))
        }
        ("Item$Properties", "stacksTo" | "setId" | "component") => (|| {
            let Some(Object::ItemProperties(index)) = this.clone() else {
                return None;
            };
            // Before the lock: the mod's codec may run. A null value leaves the item without it.
            let component = (name == "component")
                .then(|| first().as_ref().and_then(super::components::slot))
                .flatten()
                .map(|slot| (slot, (arguments[1] != 0).then(|| unboxed(slot, arguments[1])).flatten()));
            let mut all = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner);
            let properties = all.get_mut(index)?;
            match name {
                "stacksTo" => properties.stack = Some(u8::try_from(arguments[0]).ok()?),
                // The key is the one the item registers with.
                "setId" => {}
                _ => {
                    // shortcut: a component Pumpkin has no slot for yet is not a default of
                    // the registered item; the module's stacks set it.
                    if let Some((slot, value)) = component {
                        properties.components.retain(|(other, _)| *other != slot);
                        properties.components.extend(value.map(|value| (slot, value)));
                    }
                }
            }
            drop(all);
            Some(add(Object::ItemProperties(index)))
        })(),
        // A mod's item whose constructor is compiled (`mixins::hosted_constructors`): the
        // server makes the object, then vanilla's `Item` constructor takes its properties.
        // Any vanilla item class the mod's extends (`Item`, `BlockItem`, `ItemNameBlockItem`…).
        (_, "pumpkin$new")
            if descriptor.starts_with("()Lnet/minecraft/world/item/")
                && descriptor.ends_with("Item;")
                && !descriptor[28..].contains('/') =>
        {
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            items.push(ModItem { class: full_class.to_owned(), properties: Properties::default(), registered: None, fields: Default::default(), block: None });
            Some(add(Object::ModItem(items.len() - 1)))
        }
        // The fields of a mod's item class.
        (_, field) if field.starts_with("get.") && matches!(this, Some(Object::ModItem(_))) => {
            let Some(Object::ModItem(index)) = this else { return None };
            let items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            Some(items.get(index)?.fields.get(&field[4..]).copied().unwrap_or(0))
        }
        (_, field) if field.starts_with("set.") && matches!(this, Some(Object::ModItem(_))) => {
            let Some(Object::ModItem(index)) = this else { return None };
            let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            items.get_mut(index)?.fields.insert(field[4..].to_owned(), arguments[0]);
            Some(0)
        }
        (_, "pumpkin$super") if matches!(this, Some(Object::ModItem(_))) => {
            let Some(Object::ModItem(index)) = this else { return None };
            let at = super::deferred::argument_of(descriptor, "Lnet/minecraft/world/item/Item$Properties;")?;
            let Some(Object::ItemProperties(made)) = argument(*arguments.get(at)?) else { return None };
            let properties = PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner).get(made)?.clone();
            // `BlockItem(block, properties)`: the block it places.
            let block = super::deferred::argument_of(descriptor, "Lnet/minecraft/world/level/block/Block;")
                .and_then(|at| super::deferred::BlockRef::of(*arguments.get(at)?));
            let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            let item = items.get_mut(index)?;
            item.properties = properties;
            item.block = block;
            Some(0)
        }
        // `new XPTomeItem(properties)`: a class of the mod whose constructor is `super(...)`.
        (_, "<init>")
            if descriptor.starts_with("(Lnet/minecraft/world/item/Item$Properties;)")
                && full_class != "net/minecraft/world/item/Item" =>
        {
            match first() {
                Some(Object::ItemProperties(index)) => {
                    let properties = PROPERTIES
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(index)?
                        .clone();
                    pumpkin_hybrid_compat::aot::general_runtime::retain();
                    let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
                    items.push(ModItem {
                        class: full_class.to_owned(),
                        properties,
                        registered: None,
                        fields: Default::default(),
                        block: None,
                    });
                    let index = items.len() - 1;
                    drop(items);
                    Some(add(Object::ModItem(index)))
                }
                _ => None,
            }
        }
        // A vanilla item class's static factory (`SmithingTemplateItem.createArmorTrimTemplate`):
        // an item of that class with the default properties.
        (_, factory)
            if full_class.starts_with("net/minecraft/world/item/")
                && class.ends_with("Item")
                && factory.starts_with("create")
                && descriptor.ends_with(&format!(")L{full_class};")) =>
        {
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            items.push(ModItem { class: full_class.to_owned(), properties: Properties::default(), registered: None, fields: Default::default(), block: None });
            Some(add(Object::ModItem(items.len() - 1)))
        }
        // Any other vanilla item class's constructor (`SmithingTemplateItem(texts…)`): an item
        // of that class, with its `Item.Properties` wherever they are, else the default ones.
        // shortcut: what the class adds (a template's texts) is not kept; the modded client
        // shows it from its own item.
        (_, "<init>")
            if full_class.starts_with("net/minecraft/world/item/")
                && class.ends_with("Item")
                && descriptor.ends_with(&format!(")L{full_class};")) =>
        {
            let properties = super::deferred::argument_of(descriptor, "Lnet/minecraft/world/item/Item$Properties;")
                .and_then(|at| match argument(*arguments.get(at)?) {
                    Some(Object::ItemProperties(index)) => PROPERTIES.lock().unwrap_or_else(PoisonError::into_inner).get(index).cloned(),
                    _ => None,
                })
                .unwrap_or_default();
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
            items.push(ModItem { class: full_class.to_owned(), properties, registered: None, fields: Default::default(), block: None });
            Some(add(Object::ModItem(items.len() - 1)))
        }
        ("DataComponentType", "instanceof") => {
            Some(matches!(this, Some(Object::ComponentType(_))).into())
        }
        ("Item" | "ItemLike", "instanceof") => {
            Some(matches!(this, Some(Object::ModItem(_) | Object::ModBlockItem(..) | Object::Item(_))).into())
        }
        // `Registry.register(BuiltInRegistries.ITEM, id, item)`.
        ("Registry", "register")
            if arguments.len() == 3
                && matches!(first(), Some(Object::BuiltInRegistry("minecraft:item")))
                && matches!(argument(arguments[2]), Some(Object::ModItem(_))) =>
        {
            (|| {
                let (Some(Object::Identifier(id)), Some(Object::ModItem(index))) =
                    (argument(arguments[1]), argument(arguments[2]))
                else {
                    return None;
                };
                let mut items = ITEMS.lock().unwrap_or_else(PoisonError::into_inner);
                let item = items.get_mut(index)?;
                let registered = Item::register_dynamic(ItemRegistration {
                    key: id.clone(),
                    components: item
                        .properties
                        .components
                        .iter()
                        .map(|(slot, value)| {
                            (
                                *slot,
                                Box::new(ModComponentImpl { slot: *slot, value: value.clone() })
                                    as Box<dyn DataComponentImpl>,
                            )
                        })
                        .chain(item.properties.food.into_iter().flat_map(food_components))
                        .collect(),
                    max_stack_size: item.properties.stack,
                })
                .map_err(|error| warn(&format!("objeto {id}: {error:?}")))
                .ok()?;
                item.registered = Some((registered.id, arguments[2]));
                keep_item_word(registered.id, arguments[2]);
                // A mod's `BlockItem`: its block drops and picks as it.
                if let Some(block) = item.block.and_then(|block| match block {
                    super::deferred::BlockRef::Vanilla(block) => Some(block),
                    super::deferred::BlockRef::Mod(index) => super::deferred::registered_block(index),
                }) {
                    pumpkin_data::Block::link_dynamic_item(block.name, registered.id)
                        .map_err(|error| warn(&format!("objeto {id}: {error:?}")))
                        .ok()?;
                }
                Some(arguments[2])
            })()
        }
        // `Registry.register(ITEM, key, new BlockItem(block, properties))`.
        ("Registry", "register")
            if arguments.len() == 3
                && matches!(first(), Some(Object::BuiltInRegistry("minecraft:item")))
                && matches!(argument(arguments[2]), Some(Object::ModBlockItem(..))) =>
        {
            let (Some(Object::Identifier(id)), Some(Object::ModBlockItem(block, stack))) = (argument(arguments[1]), argument(arguments[2])) else {
                return None;
            };
            let registered = Item::register_dynamic(ItemRegistration { key: id.clone(), components: Vec::new(), max_stack_size: Some(stack) })
                .map_err(|error| warn(&format!("objeto {id}: {error:?}")))
                .ok()?;
            keep_item_word(registered.id, arguments[2]);
            pumpkin_data::Block::link_dynamic_item(&block, registered.id).map_err(|error| warn(&format!("objeto {id}: {error:?}"))).ok()?;
            Some(arguments[2])
        }
        // Creative tabs are the client's: the server registers nothing for them.
        ("CreativeModeTabs", _) | ("CreativeModeTab$TabVisibility", _) => Some(add(Object::Inert)),
        ("FabricItemGroup", "builder") | ("CreativeModeTab", "builder") => Some(add(Object::Inert)),
        ("CreativeModeTab$Builder", _) if matches!(this, Some(Object::Inert)) => Some(add(Object::Inert)),
        ("CreativeModeTabEvents", "modifyOutputEvent") => Some(add(Object::Inert)),
        ("ItemGroupEvents", "modifyEntriesEvent" | "static.MODIFY_ENTRIES_ALL") => Some(add(Object::Inert)),
        ("Event", "register") if matches!(this, Some(Object::Inert)) => Some(0),
        ("Language", "getInstance") => Some(add(Object::Inert)),
        ("Language", "has") => {
            let key = read_string(arguments[0])?;
            Some(super::texts::translate(&key, &[]).is_some().into())
        }
        // A colour by its index, as Collective's `ColourFunctions` gives it.
        // Vanilla's items: `Items.BOWL` is `bowl`.
        ("Items", field) if field.starts_with("static.") && Item::from_registry_key(&field[7..].to_ascii_lowercase()).is_some() => {
            Some(item(Item::from_registry_key(&field[7..].to_ascii_lowercase())?))
        }
        ("ChatFormatting", _) if name.starts_with("static.") => Some(
            super::collective::colour_named(&name[7..]).unwrap_or_else(|| add(Object::Inert)),
        ),
        // What `use` reads and changes.
        ("LivingEntity" | "Player" | "ServerPlayer", "getItemInHand") if matches!(this, Some(Object::Player(_))) => match (this?, first()) {
            (Object::Player(player), Some(Object::Hand(hand))) => {
                Some(add(in_hand(&player, hand)))
            }
            _ => None,
        },
        ("ItemStack", "save" | "saveOptional") if descriptor.starts_with("(Lnet/minecraft/core/HolderLookup$Provider;)") => {
            let saved = with_stack(&this?, |stack| (!stack.is_empty()).then(|| stack.to_nbt()))??;
            Some(super::codecs::new_compound(saved.unwrap_or_default()))
        }
        // Onto a tag that may have more, as `ContainerHelper` gives each slot's.
        ("ItemStack", "save") if matches!(argument(arguments[1]), Some(Object::Compound(_))) => {
            let saved = with_stack(&this?, ItemStack::to_nbt)??;
            super::engine_hooks::compound(&argument(arguments[1])?, |tag| {
                saved.child_tags.into_iter().for_each(|(key, value)| tag.put(&key, value));
            })?;
            Some(arguments[1])
        }
        ("ItemStack", "parseOptional") => {
            let saved = super::engine_hooks::compound(&argument(arguments[1])?, |tag| tag.clone())?;
            let stack = ItemStack::read_item_stack(&saved).unwrap_or(ItemStack::EMPTY.clone());
            Some(add(Object::Stack(Rc::new(RefCell::new(stack)))))
        }
        // `None` where a bridge wraps the answer in an `Optional`.
        ("ItemStack", "parse") => {
            let saved = super::engine_hooks::compound(&argument(arguments[1])?, |tag| tag.clone())?;
            Some(ItemStack::read_item_stack(&saved).map_or(0, |stack| add(Object::Stack(Rc::new(RefCell::new(stack))))))
        }
        ("LivingEntity" | "Player" | "ServerPlayer", "getMainHandItem") => {
            Some(add(in_hand(&player(this)?, Hand::Right)))
        }
        ("Player" | "ServerPlayer" | "Entity", "isCrouching") => {
            Some(player(this)?.get_entity().is_sneaking().into())
        }
        ("Player" | "ServerPlayer", "isCreative") => Some(
            (player(this)?.gamemode.load() == pumpkin_util::GameMode::Creative).into(),
        ),
        // Only a player spectates.
        ("Entity" | "LivingEntity", "isSpectator") if matches!(this, Some(Object::Entity(_))) => Some(0),
        ("Player" | "ServerPlayer" | "Entity" | "LivingEntity", "isSpectator") => Some(
            (player(this)?.gamemode.load() == pumpkin_util::GameMode::Spectator).into(),
        ),
        ("Player" | "ServerPlayer" | "Entity", "getScoreboardName") => {
            Some(string(&player(this)?.gameprofile.name))
        }
        ("Player", "isShiftKeyDown") => Some(player(this)?.get_entity().is_sneaking().into()),
        ("Player", "get.experienceLevel") => Some(player(this)?.get_experience_level().into()),
        ("Player", "get.experienceProgress") => {
            Some(i64::from(player(this)?.get_experience_progress().to_bits()))
        }
        // Vanilla `Player.getXpNeededForNextLevel`.
        ("Player", "getXpNeededForNextLevel") => {
            Some(points_in_level(player(this)?.get_experience_level()).into())
        }
        // The fields XP Tome writes, which the client gets as vanilla sends them. Pumpkin keeps
        // the points within the level, vanilla's `floor(progress * xpNeededForNextLevel)`, and
        // no total, which vanilla only shows on the death screen.
        ("Player", "set.totalExperience") => Some(0),
        ("Player", "set.experienceLevel" | "set.experienceProgress") => {
            let player = player(this)?;
            let (mut level, mut progress) = (
                player.get_experience_level(),
                player.get_experience_progress(),
            );
            if name == "set.experienceLevel" {
                level = arguments[0] as i32;
            } else {
                progress = float(arguments[0]);
            }
            let points = (progress * points_in_level(level) as f32).floor() as i32;
            player.set_experience(level, progress, points);
            Some(0)
        }
        // A player's world, also as `ServerPlayer` or `Entity`.
        ("Player" | "ServerPlayer" | "LivingEntity" | "Entity", "level") if matches!(this, Some(Object::Player(_))) => {
            Some(add(Object::World(player(this)?.world())))
        }
        ("Player", "blockPosition") => {
            let position = player(this)?.get_entity().block_pos.load();
            Some(add(Object::Pos(position.0.x, position.0.y, position.0.z)))
        }
        ("Player", "getX" | "getY" | "getZ") => {
            let position = player(this)?.get_entity().pos.load();
            let value = match name {
                "getX" => position.x,
                "getY" => position.y,
                _ => position.z,
            };
            Some(value.to_bits() as i64)
        }
        ("Level", "isClientSide") => Some(0),
        ("Level", "getRandom") => Some(add(Object::LevelRandom)),
        ("RandomSource", "create" | "createThreadSafe") if arguments.is_empty() => Some(add(Object::LevelRandom)),
        ("RandomSource", _) if matches!(this, Some(Object::LevelRandom)) => {
            use rand::RngExt;
            let mut random = rand::rng();
            match (name, arguments.len()) {
                ("instanceof", _) => Some(1),
                // shortcut: the draws stay unseeded; seed them when a mod's server side must repeat them.
                ("setSeed", _) => Some(0),
                ("nextInt", 0) => Some(i64::from(random.random::<i32>())),
                ("nextInt" | "nextIntBetweenInclusive", _) => {
                    let (from, to) = match arguments {
                        [to] => (0, *to as i32),
                        _ => (arguments[0] as i32, arguments[1] as i32),
                    };
                    let to = i64::from(to) + i64::from(name == "nextIntBetweenInclusive");
                    (i64::from(from) < to).then(|| random.random_range(i64::from(from)..to))
                }
                ("nextLong", _) => Some(random.random()),
                ("nextFloat", _) => Some(i64::from(random.random::<f32>().to_bits())),
                ("nextDouble", _) => Some(random.random::<f64>().to_bits() as i64),
                ("nextBoolean", _) => Some(i64::from(random.random::<bool>())),
                // Box-Muller: the same distribution as vanilla's polar method.
                ("nextGaussian", _) => {
                    let radius = (-2.0 * (1.0 - random.random::<f64>()).ln()).sqrt();
                    let angle = std::f64::consts::TAU * random.random::<f64>();
                    Some((radius * angle.cos()).to_bits() as i64)
                }
                ("triangle", 2) => {
                    let (mode, deviation) = (
                        f64::from_bits(arguments[0] as u64),
                        f64::from_bits(arguments[1] as u64),
                    );
                    let spread = random.random::<f64>() - random.random::<f64>();
                    Some((mode + deviation * spread).to_bits() as i64)
                }
                _ => None,
            }
        }
        ("SoundEvents", "static.EXPERIENCE_ORB_PICKUP") => sound("entity.experience_orb.pickup"),
        ("SoundEvents", "static.PLAYER_LEVELUP") => sound("entity.player.levelup"),
        ("SoundEvents", "static.CHICKEN_EGG") => sound("entity.chicken.egg"),
        ("SoundSource", "static.PLAYERS") => Some(add(Object::SoundSource)),
        // `Level.playSound(null, pos, sound, source, volume, pitch)`: at the block's centre,
        // for every player.
        ("Level", "playSound") if arguments.len() == 6 => {
            match (this?, argument(arguments[1]), argument(arguments[2])) {
                (Object::World(world), Some(Object::Pos(x, y, z)), Some(Object::Sound(sound))) => {
                    let at =
                        Vector3::new(f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5);
                    world.play_sound_fine(
                        sound,
                        SoundCategory::Players,
                        &at,
                        float(arguments[4]),
                        float(arguments[5]),
                    );
                    Some(0)
                }
                (Object::World(world), Some(Object::Pos(x, y, z)), Some(Object::SoundEvent(id))) => {
                    if let Some(sound) = Sound::from_name(id.strip_prefix("minecraft:").unwrap_or(&id)) {
                        let at =
                            Vector3::new(f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5);
                        world.play_sound_fine(
                            sound,
                            SoundCategory::Players,
                            &at,
                            float(arguments[4]),
                            float(arguments[5]),
                        );
                    }
                    Some(0)
                }
                _ => None,
            }
        }
        ("ExperienceOrb", "<init>") => match first() {
            Some(Object::World(world)) => Some(add(Object::Orb(
                world,
                Vector3::new(
                    f64::from_bits(arguments[1] as u64),
                    f64::from_bits(arguments[2] as u64),
                    f64::from_bits(arguments[3] as u64),
                ),
                arguments[4] as i32,
            ))),
            _ => None,
        },
        ("Entity" | "ExperienceOrb", "instanceof") if matches!(this, Some(Object::Orb(..))) => Some(1),
        ("ExperienceOrb", "award") => {
            let Some(Object::World(world)) = first() else { return None };
            ExperienceOrbEntity::spawn(&world, super::bodies::point(&arguments[1..2])?, u32::try_from(arguments[2] as i32).unwrap_or(0));
            Some(0)
        }
        // `Items.LIME_DYE` is of the colour `lime`.
        ("DyeItem", "instanceof" | "getDyeColor") => {
            let of = Item::from_id(item_id(&this?)?)?.registry_key.strip_suffix("_dye")
                .and_then(|colour| super::deferred::DYE_COLORS.iter().position(|known| *known == colour));
            if name == "instanceof" { Some(of.is_some().into()) } else { of.map(|ordinal| super::deferred::dye(ordinal as u8)) }
        }
        ("SuspiciousEffectHolder", "tryGet") => {
            let flower = item_id(&first()?)?;
            Some(get_suspicious_effects(flower).map_or(0, |_| add(Object::StewEffects(flower))))
        }
        ("SuspiciousEffectHolder", "getSuspiciousEffects") if matches!(this, Some(Object::StewEffects(_))) => Some(add(this?)),
        ("ItemStack", "set") if matches!(argument(arguments[1]), Some(Object::StewEffects(_))) => {
            let Some(Object::StewEffects(flower)) = argument(arguments[1]) else { return None };
            let effects = get_suspicious_effects(flower)?
                .iter()
                .map(|one| SuspiciousStewEffect { effect: one.effect.minecraft_name.into(), duration: one.duration })
                .collect();
            change_stack(&this?, |stack| {
                stack.patch.retain(|(slot, _)| *slot != DataComponent::SuspiciousStewEffects);
                stack.patch.push((DataComponent::SuspiciousStewEffects, Some(SuspiciousStewEffectsImpl { effects }.to_dyn())));
            })?;
            // Nobody reads what the stew had before.
            Some(0)
        }
        // A dropped stack, which the level's `addFreshEntity` puts in the world.
        ("ItemEntity", "<init>") if descriptor.starts_with("(Lnet/minecraft/world/level/Level;DDDLnet/minecraft/world/item/ItemStack;") => {
            let Some(Object::World(world)) = first() else { return None };
            let at = |index: usize| f64::from_bits(arguments[index] as u64);
            let stack = with_stack(&argument(arguments[4])?, |stack| stack.clone())?;
            let entity = pumpkin_core::entity::Entity::new(world, Vector3::new(at(1), at(2), at(3)), &pumpkin_data::entity::EntityType::ITEM);
            let item = pumpkin_core::entity::item::ItemEntity::new(entity, stack);
            item.set_pickup_delay(0);
            if descriptor.contains("ItemStack;DDD)") {
                pumpkin_core::entity::EntityBase::get_entity(&item).velocity.store(Vector3::new(at(5), at(6), at(7)));
            }
            Some(add(Object::Entity(Arc::new(item))))
        }
        ("Level", "addFreshEntity") => match (this?, first()) {
            (Object::World(_), Some(Object::Orb(world, at, amount))) => {
                ExperienceOrbEntity::spawn(&world, at, u32::try_from(amount).unwrap_or(0));
                Some(1)
            }
            _ => None,
        },
        // A potion's stack, as `PotionContents.createItemStack(Items.POTION, Potions.WATER)`.
        // shortcut: the potion's contents are not set on the stack; set Pumpkin's
        // `PotionContents` component when a mod's brewing must make the real potion.
        ("PotionContents", "createItemStack") => {
            let item = Item::from_id(item_id(&first()?)?)?;
            Some(add(Object::Stack(Rc::new(RefCell::new(ItemStack::new(1, item))))))
        }
        // `new ItemStack(item)` and `new ItemStack(item, count)`.
        ("ItemStack", "<init>")
            if descriptor.starts_with("(Lnet/minecraft/core/Holder;)") || descriptor.starts_with("(Lnet/minecraft/world/level/ItemLike;)") || descriptor.starts_with("(Lnet/minecraft/world/level/ItemLike;I)") =>
        {
            let object = match first()? {
                Object::ItemHolder(item) => argument(item)?,
                object => object,
            };
            let Some(id) = item_id(&object) else {
                let kind = match &object {
                    Object::ModItem(index) => format!("ítem del mod {} sin registrar", item_class(*index).unwrap_or_default()),
                    Object::ModBlockItem(block, _) => format!("ítem del bloque {block} sin enlazar"),
                    Object::ModBlock(_) | Object::Block(_) => "un bloque".to_owned(),
                    _ => "otro objeto".to_owned(),
                };
                warn(&format!("ItemStack de {kind}"));
                return None;
            };
            let item = Item::from_id(id)?;
            let count = if descriptor.starts_with("(Lnet/minecraft/world/level/ItemLike;I)") { u8::try_from(arguments[1]).ok()? } else { 1 };
            Some(add(Object::Stack(Rc::new(RefCell::new(ItemStack::new(count, item))))))
        }
        // What it parses is the stack it names: that stands for the result, its item and patch.
        ("ItemParser", "<init>") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        ("ItemParser", "parse") => {
            use pumpkin_core::command::{argument_types::{argument_type::ArgumentType, item::ItemStackArgumentType}, string_reader::StringReader};
            let rest = |read| read_string(super::values::helper("rest", "(Ljava/lang/Object;I)Ljava/lang/String;", &[arguments[0], read])?);
            let text = rest(0)?;
            let mut reader = StringReader::new(text.as_str());
            // shortcut: a text it cannot parse is refused, vanilla's `CommandSyntaxException` is not made.
            let stack = ArgumentType::<pumpkin_core::command::CommandSource>::parse(&ItemStackArgumentType, &mut reader).ok()?;
            rest(text[..reader.cursor()].encode_utf16().count() as i64)?;
            Some(add(Object::Stack(Rc::new(RefCell::new(stack)))))
        }
        ("ItemParser$ItemResult", "item") => with_stack(&this?, |stack| add(Object::ItemHolder(item_object(stack.item)))),
        ("ItemParser$ItemResult", "components") => with_stack(&this?, |stack| add(Object::Stack(Rc::new(RefCell::new(stack.clone()))))),
        ("DataComponentPatch", "entrySet") if matches!(this, Some(Object::Stack(_))) => {
            // shortcut: only a patch with nothing in it lists its entries, which is what a plain id gives.
            with_stack(&this?, |stack| stack.patch.is_empty())?
                .then(pumpkin_hybrid_compat::aot::general_runtime::array_list)
                .flatten()
        }
        ("ItemStack", "applyComponents") if matches!(first(), Some(Object::Stack(_))) => {
            let patch = with_stack(&first()?, |stack| stack.patch.clone())?;
            change_stack(&this?, |stack| {
                for (component, value) in patch {
                    stack.patch.retain(|(known, _)| *known != component);
                    stack.patch.push((component, value));
                }
            })
            .map(|()| 0)
        }
        ("ItemStack", "static.EMPTY") => Some(add(Object::Stack(Rc::new(RefCell::new(
            ItemStack::EMPTY.clone(),
        ))))),
        ("ItemStack", "getItem") => with_stack(&this?, |stack| item_object(stack.item)),
        ("ItemStack", "copy") => with_stack(&this?, |stack| add(Object::Stack(Rc::new(RefCell::new(stack.clone()))))),
        ("ItemStack", "getUseDuration") => with_stack(&this?, |stack| i64::from(stack.get_max_use_time())),
        ("ItemStack", "getMaxStackSize") => with_stack(&this?, |stack| i64::from(stack.get_max_stack_size())),
        ("ItemStack", "shrink" | "grow" | "setCount") => {
            let by = arguments[0] as i32;
            change_stack(&this?, |stack| {
                let count = i32::from(stack.item_count);
                stack.item_count = match name {
                    "shrink" => count - by,
                    "grow" => count + by,
                    _ => by,
                }
                .clamp(0, 99) as u8;
            })
            .map(|()| 0)
        }
        // Vanilla's `consume`: a creative player's stack stays.
        ("ItemStack", "consume") => {
            let kept = matches!(argument(arguments[1]), Some(Object::Player(player)) if player.is_creative());
            let by = if kept { 0 } else { (arguments[0] as i32).clamp(0, 99) as u8 };
            change_stack(&this?, |stack| stack.item_count = stack.item_count.saturating_sub(by)).map(|()| 0)
        }
        ("ItemStack", "split" | "copyWithCount" | "copyAndClear" | "consumeAndReturn") => {
            let object = this?;
            let mut taken = with_stack(&object, Clone::clone)?;
            let count = match name {
                "copyAndClear" => taken.item_count,
                "copyWithCount" => (arguments[0] as i32).clamp(0, 99) as u8,
                _ => (arguments[0] as i32).clamp(0, taken.item_count.into()) as u8,
            };
            let left = taken.item_count.saturating_sub(count);
            taken.item_count = count;
            if name != "copyWithCount" {
                change_stack(&object, |stack| stack.item_count = left)?;
            }
            Some(add(Object::Stack(Rc::new(RefCell::new(taken)))))
        }
        ("ItemStack", "isSameItem" | "isSameItemSameComponents" | "matches") => {
            let (one, other) = (with_stack(&first()?, Clone::clone)?, with_stack(&argument(arguments[1])?, Clone::clone)?);
            let empty = one.is_empty() && other.is_empty();
            Some(i64::from(match name {
                "isSameItem" => one.item.id == other.item.id,
                "matches" => empty || one.item_count == other.item_count && one.are_items_and_components_equal(&other),
                _ => empty || one.are_items_and_components_equal(&other),
            }))
        }
        // shortcut: only the item, which equal stacks share; add the components when a mod fills a map with many of one item.
        ("ItemStack", "hashItemAndComponents") => with_stack(&first()?, |stack| i64::from(i32::from(stack.item.id) + 31)),
        ("ItemStack", "getHoverName" | "getDisplayName") => {
            // shortcut: an item's own name in the server's English, not translated by the client.
            with_stack(&this?, |stack| {
                let name = stack.get_custom_name().cloned();
                add(super::texts::text(name.unwrap_or_else(|| pumpkin_util::text::TextComponent::text(stack.get_hover_name()))))
            })
        }
        ("ItemStack", "limitSize") => {
            let limit = (arguments[0] as i32).clamp(0, 99) as u8;
            change_stack(&this?, |stack| stack.item_count = stack.item_count.min(limit)).map(|()| 0)
        }
        ("ItemStack", "isStackable") => with_stack(&this?, |stack| {
            (stack.get_max_stack_size() > 1 && !(stack.is_damageable() && stack.get_damage() > 0)).into()
        }),
        ("ItemStack", "isItemEnabled") => Some(1),
        ("ItemStack", "listMatches") => {
            let (one, other) = (read_list(arguments[0])?, read_list(arguments[1])?);
            let same = |(one, other): (&i64, &i64)| {
                with_stack(&argument(*one)?, |one| {
                    with_stack(&argument(*other)?, |other| {
                        one.is_empty() && other.is_empty()
                            || one.item_count == other.item_count && one.are_items_and_components_equal(other)
                    })
                })?
            };
            Some((one.len() == other.len() && one.iter().zip(&other).all(|pair| same(pair) == Some(true))).into())
        }
        // Equal lists have equal items; their components are left to `listMatches`.
        ("ItemStack", "hashStackList") => {
            let ids = read_list(arguments[0])?.into_iter().map(|one| with_stack(&argument(one)?, |stack| i32::from(stack.item.id)));
            Some(ids.collect::<Option<Vec<i32>>>()?.into_iter().fold(0i32, |hash, id| hash.wrapping_mul(31).wrapping_add(id)).into())
        }
        // shortcut: what an item does when another is put on it in a menu, as a bundle; ask the
        // item's class when a mod's menu needs it.
        ("ItemStack", "overrideStackedOnOther" | "overrideOtherStackedOnMe") => Some(0),
        ("ItemStack", "isEmpty") => with_stack(&this?, |stack| i64::from(stack.is_empty())),
        // A tool's wear, as vanilla's `ItemStack` reads and changes it.
        ("ItemStack", "isDamageableItem") => with_stack(&this?, |stack| i64::from(stack.is_damageable())),
        ("ItemStack", "getMaxDamage") => {
            with_stack(&this?, |stack| i64::from(stack.get_max_damage().unwrap_or(0)))
        }
        ("ItemStack", "getDamageValue") => with_stack(&this?, |stack| i64::from(stack.get_damage())),
        ("ItemStack", "isDamaged") => with_stack(&this?, |stack| i64::from(stack.is_damageable() && stack.get_damage() > 0)),
        ("ItemStack", "isEnchanted") => with_stack(&this?, |stack| {
            stack.get_data_component::<EnchantmentsImpl>().is_some_and(|held| !held.enchantment.is_empty()).into()
        }),
        ("ItemStack", "isCorrectToolForDrops") => match first()? {
            Object::State(id) => {
                let block = pumpkin_data::Block::from_state_id(pumpkin_data::BlockStateId::from_raw(id)?);
                with_stack(&this?, |stack| i64::from(stack.is_correct_for_drops(block)))
            }
            _ => None,
        },
        // `hurtAndBreak(amount, entity, slot)`: the stack loses `amount` durability.
        // shortcut: Unbreaking and the broken item's sound are left out; add them when a mod
        // wears enchanted tools.
        ("ItemStack", "hurtAndBreak") if descriptor.starts_with("(I") => {
            let amount = arguments[0] as i32;
            change_stack(&this?, |stack| {
                let _ = stack.damage_item(amount);
            })
            .map(|()| 0)
        }
        ("Item", "getDestroySpeed") => match (first()?, argument(arguments[1])?) {
            (stack, Object::State(id)) => {
                let block = pumpkin_data::Block::from_state_id(pumpkin_data::BlockStateId::from_raw(id)?);
                with_stack(&stack, |stack| i64::from(stack.get_speed(block).to_bits()))
            }
            _ => None,
        },
        // The slot `hurtAndBreak` names, which wears the stack it is called on.
        // A slot by vanilla's name of it (`getName`); the others stay inert.
        ("EquipmentSlot", field) if field.starts_with("static.") => Some(
            ["MAINHAND", "OFFHAND", "FEET", "LEGS", "CHEST", "HEAD", "BODY", "SADDLE"]
                .into_iter()
                .find(|slot| *slot == &field[7..])
                .map_or_else(
                    || add(Object::Inert),
                    |slot| super::constant(Object::Equipment(slot), |known| matches!(known, Object::Equipment(other) if *other == slot)),
                ),
        ),
        ("EquipmentSlot", "instanceof") => Some(i64::from(matches!(this?, Object::Equipment(_)))),
        ("EquipmentSlot", "getName") => match this? {
            Object::Equipment(slot) => Some(super::string_of(&slot.to_ascii_lowercase())),
            _ => None,
        },
        ("Enchantments", field) if field.starts_with("static.") => {
            Some(add(Object::ResourceKey(format!("minecraft:{}", field[7..].to_ascii_lowercase()))))
        }
        // shortcut: vanilla's enchantments only; a datapack's own one is not found.
        ("Registry" | "DefaultedRegistry", "getHolder" | "getHolderOrThrow") if matches!(this, Some(Object::BuiltInRegistry("minecraft:enchantment"))) => {
            let Some(Object::ResourceKey(key) | Object::Identifier(key)) = first() else { return Some(None) };
            match pumpkin_data::Enchantment::from_name(&key) {
                Some(found) => Some(add(Object::EnchantmentHolder(found))),
                None => (name == "getHolder").then_some(0),
            }
        }
        ("EnchantmentHelper", "getItemEnchantmentLevel") => {
            let Some(Object::EnchantmentHolder(enchantment)) = first() else { return Some(None) };
            with_stack(&argument(arguments[1])?, |stack| stack.get_enchantment_level(enchantment).into())
        }
        // shortcut: only the advancements that ask for the caught item, not for the rod or the hook.
        // shortcut: the criteria a mod's code triggers advance nothing; give the engine's when a
        // mod's advancement waits for one.
        ("CriteriaTriggers", field) if field.starts_with("static.") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        ("EnchantmentEffectComponents", field) if field.starts_with("static.") => Some(constant(Object::Inert, |known| matches!(known, Object::Inert))),
        (trigger, "trigger") if trigger.ends_with("Trigger") => Some(0),
        // A stack's components are read from the stack.
        ("ItemStack", "getComponents") => Some(add(this?)),
        ("DataComponentMap", "get" | "getOrDefault" | "has") if this.as_ref().is_some_and(|this| with_stack(this, |_| ()).is_some()) => {
            return serve(("net/minecraft/world/item/ItemStack", "ItemStack", name, descriptor), this, arguments);
        }
        // shortcut: no enchantment is in a mod's tag (only datapacks would put one there).
        ("EnchantmentHelper", "hasTag") => Some(0),
        // A stat's formatter only formats what the client shows.
        ("StatFormatter", field) if field.starts_with("static.") => Some(add(Object::Inert)),
        // The pack types a mod's reload listeners name: the client's resources are not the
        // server's.
        // shortcut: `SERVER_DATA`'s listeners do not run either, so a mod's own data (Cobblemon's
        // species) does not load; run them over the mod's data when a mod needs it.
        ("PackType", "static.CLIENT_RESOURCES" | "static.SERVER_DATA") => {
            let client = name == "static.CLIENT_RESOURCES";
            Some(constant(Object::PackType(client), move |known| {
                matches!(known, Object::PackType(other) if *other == client)
            }))
        }
        ("Player" | "ServerPlayer", "causeFoodExhaustion") => {
            player(this)?.add_exhaustion(f32::from_bits(arguments[0] as u32));
            Some(0)
        }
        ("ItemStack", "getCount") => with_stack(&this?, |stack| i64::from(stack.item_count)),
        // Vanilla clamps the damage to the item's maximum, 0 for an item without durability.
        ("ItemStack", "getDamageValue") => with_stack(&this?, |stack| {
            i64::from(
                stack
                    .get_damage()
                    .clamp(0, stack.get_max_damage().unwrap_or(0)),
            )
        }),
        // In an item tag, as the registry or a data pack has it.
        ("ItemStack", "is") if descriptor == "(Lnet/minecraft/tags/TagKey;)Z" => {
            let Some(Object::Tag("minecraft:item", tag)) = first() else {
                return None;
            };
            with_stack(&this?, |stack| item_tagged(stack.item.id, &tag).into())
        }
        ("ItemStack", "getItemHolder") => with_stack(&this?, |stack| add(Object::ItemHolder(item_object(stack.item)))),
        ("Holder" | "Holder$Reference", "unwrapKey" | "key" | "is" | "getRegisteredName") if matches!(this, Some(Object::ItemHolder(_))) => {
            let Some(Object::ItemHolder(item)) = this else { return None };
            let item = Item::from_id(item_id(&argument(item)?)?)?;
            let key = if item.registry_key.contains(':') { item.registry_key.to_owned() } else { format!("minecraft:{}", item.registry_key) };
            Some(match name {
                "unwrapKey" | "key" => add(Object::ResourceKey(key)),
                "getRegisteredName" => string(&key),
                _ => match first()? {
                    Object::Tag("minecraft:item", tag) => item_tagged(item.id, &tag).into(),
                    Object::ResourceKey(other) | Object::Identifier(other) => (other == key).into(),
                    _ => return None,
                },
            })
        }
        // A block's item, by its registry name as vanilla's block items; air for none.
        ("Block", "asItem") => match this? {
            Object::Block(block) => Some(item_object(Item::from_registry_key(block.name).unwrap_or(&Item::AIR))),
            _ => None,
        },
        ("Item", "hasCraftingRemainingItem" | "getCraftingRemainingItem" | "getCraftingRemainder")
            if !descriptor.ends_with("ItemStackTemplate;") =>
        {
            let found = Item::from_id(item_id(&this?)?)?;
            Some(match (name, found.crafting_remainder) {
                ("hasCraftingRemainingItem", left) => left.is_some().into(),
                (_, Some(left)) => item_object(left),
                (_, None) => 0,
            })
        }
        (_, "byItem") if descriptor == "(Lnet/minecraft/world/item/Item;)Lnet/minecraft/world/level/block/Block;" => {
            let item = item_id(&first()?)?;
            Some(super::block(pumpkin_data::Block::from_item_id(item).unwrap_or(&pumpkin_data::Block::AIR)))
        }
        ("ItemStack", "hasFoil") => with_stack(&this?, |stack| stack.has_foil().into()),
        // The crop's own code runs with the stack free.
        ("BoneMealItem", "growCrop") => {
            let Some(Object::World(world)) = argument(arguments[1]) else { return Some(None) };
            let Some(Object::Pos(x, y, z)) = argument(arguments[2]) else { return Some(None) };
            let at = BlockPos::new(x, y, z);
            let (block, state) = world.get_block_and_state(&at);
            let grown = world.block_registry.bone_meal(block, &world, &at, state.id);
            if grown {
                change_stack(&first()?, |stack| stack.decrement(1))?;
            }
            Some(grown.into())
        }
        // The clients' numbers, as the registry's `getId` gives them.
        ("Item", "byId") => {
            let key = crate::multiversion::client_key("minecraft:item", arguments[0] as i32)?;
            let key = if key == "minecraft:chain" { "iron_chain" } else { key.strip_prefix("minecraft:").unwrap_or(&key) };
            Some(item_object(Item::from_registry_key(key)?))
        }
        ("Item", "toString") => {
            let found = Item::from_id(item_id(&this?)?)?;
            Some(string(&normalize_id(found.registry_key)))
        }
        // Only a mob asks, to have an egg of its own kind make its young: the server's eggs make
        // vanilla's creatures, which are never the module's.
        ("SpawnEggItem", "instanceof") => Some(0),
        ("Item", "builtInRegistryHolder") => {
            let item = Item::from_id(item_id(&this?)?)?;
            Some(add(Object::ItemHolder(item_object(item))))
        }
        ("Item", "getPlayerPOVHitResult") => {
            super::values::helper("seen", "(Lnet/minecraft/world/entity/player/Player;Ljava/lang/Object;)Ljava/lang/Object;", &arguments[1..])
        }
        ("Item", "getDefaultInstance") => {
            let item = Item::from_id(item_id(&this?)?)?;
            Some(add(Object::Stack(Rc::new(RefCell::new(ItemStack::new(1, item))))))
        }
        ("ItemStack", "is") => {
            let id = match first()? {
                Object::ItemHolder(item) => item_id(&argument(item)?)?,
                item => item_id(&item)?,
            };
            with_stack(&this?, |stack| i64::from(stack.item.id == id))
        }
        // No stack carries a type the server does not store: `set` is refused for it.
        ("ItemStack", "has" | "get") if super::components::unstored(first().as_ref()) => Some(0),
        ("ItemStack", "getOrDefault") if super::components::unstored(first().as_ref()) => Some(arguments[1]),
        ("ItemStack", "get") if matches!(first(), Some(Object::ComponentType(_))) => {
            let slot = super::components::slot(&first()?)?;
            match with_stack(&this?, |stack| mod_value(stack, slot))? {
                Some(value) => boxed(slot, value),
                None => Some(0),
            }
        }
        ("ItemStack", "has") if matches!(first(), Some(Object::VanillaComponent(_))) => {
            let Some(Object::VanillaComponent(slot)) = first() else { return Some(None) };
            with_stack(&this?, |stack| i64::from(stack.has_data_component(slot)))
        }
        ("ItemStack", "has") => {
            let slot = super::components::slot(&first()?)?;
            with_stack(&this?, |stack| i64::from(stack.has_data_component(slot)))
        }
        ("ItemStack", "getOrDefault") => {
            let slot = super::components::slot(&first()?)?;
            match with_stack(&this?, |stack| mod_value(stack, slot))? {
                Some(value) => boxed(slot, value),
                None => Some(arguments[1]),
            }
        }
        ("ItemStack", "set") => {
            let slot = super::components::slot(&first()?)?;
            let value = if arguments[1] == 0 {
                None
            } else {
                Some(unboxed(slot, arguments[1])?)
            };
            let previous = change_stack(&this?, |stack| {
                let previous = mod_value(stack, slot);
                set_component(stack, slot, value);
                previous
            })?;
            match previous {
                Some(value) => boxed(slot, value),
                None => Some(0),
            }
        }
        ("InteractionResult", "static.PASS") => Some(add(Object::UseResult(UseResult::Pass))),
        ("InteractionResult", "static.SUCCESS_SERVER") => {
            Some(add(Object::UseResult(UseResult::Success)))
        }
        ("InteractionResult", "static.CONSUME") => Some(add(Object::UseResult(UseResult::Consume))),
        ("InteractionResult$Success", "heldItemTransformedTo") => {
            let stack = with_stack(&first()?, |stack| stack.clone())?;
            Some(add(Object::UseResult(UseResult::Transformed(stack))))
        }
        // The anvil of a hook at `createResult`'s return.
        (_, "get.inputSlots") if matches!(this, Some(Object::Anvil(_))) => match this? {
            Object::Anvil(anvil) => Some(add(Object::AnvilInputs(anvil))),
            _ => None,
        },
        (_, "get.resultSlots") if matches!(this, Some(Object::Anvil(_))) => match this? {
            Object::Anvil(anvil) => Some(add(Object::AnvilResult(anvil))),
            _ => None,
        },
        (_, "get.player") if matches!(this, Some(Object::Anvil(_))) => match this? {
            Object::Anvil(anvil) => {
                let player = anvil.borrow().player.clone()?;
                Some(add(Object::Player(player)))
            }
            _ => None,
        },
        (_, "get.cost") if matches!(this, Some(Object::Anvil(_))) => match this? {
            Object::Anvil(anvil) => Some(add(Object::AnvilCost(anvil))),
            _ => None,
        },
        (_, "set.repairItemCountCost") if matches!(this, Some(Object::Anvil(_))) => match this? {
            Object::Anvil(anvil) => {
                anvil.borrow_mut().change.repair_item_count_cost = Some(arguments[0] as i32);
                Some(0)
            }
            _ => None,
        },
        ("Container", "getItem") => match this? {
            Object::AnvilInputs(anvil) => {
                let stack = anvil
                    .borrow()
                    .inputs
                    .get(usize::try_from(arguments[0]).ok()?)?
                    .clone();
                Some(add(Object::Stack(Rc::new(RefCell::new(stack)))))
            }
            _ => None,
        },
        ("ResultContainer", "setItem") => match (this?, argument(arguments[1])) {
            (Object::AnvilResult(anvil), Some(stack)) if arguments[0] == 0 => {
                if !with_stack(&stack, |stack| stack.is_empty())? {
                    return None;
                }
                anvil.borrow_mut().change.clear_result = true;
                Some(0)
            }
            _ => None,
        },
        ("DataSlot", "set") => match this? {
            Object::AnvilCost(anvil) => {
                anvil.borrow_mut().change.cost = Some(arguments[0] as i32);
                Some(0)
            }
            _ => None,
        },
        ("ItemPredicate$Builder", "item") => {
            Some(add(Object::ItemPredicateBuilder(Rc::new(RefCell::new(
                ItemPredicateSpec::default(),
            )))))
        }
        ("ItemPredicate$Builder", "of") if matches!(this, Some(Object::ItemPredicateBuilder(_))) => {
            let Some(Object::ItemPredicateBuilder(spec)) = this else {
                return None;
            };
            let target = arguments.last().copied().unwrap_or(0);
            if let Some(Object::Tag(_, tag)) = argument(target) {
                spec.borrow_mut().tags.push(tag);
            } else if let Some(words) = read_array(target) {
                let mut guard = spec.borrow_mut();
                for word in words {
                    match argument(word) {
                        Some(Object::Item(found)) => {
                            guard.items.push(normalize_id(found.registry_key));
                        }
                        Some(Object::Block(block)) => {
                            guard.items.push(normalize_id(block.name));
                        }
                        Some(other) => {
                            if let Some(found) = item_id(&other).and_then(Item::from_id) {
                                guard.items.push(normalize_id(found.registry_key));
                            } else if let Some(key) = lookup_mod_key("minecraft:item", word) {
                                guard.items.push(key);
                            } else {
                                return Some(None);
                            }
                        }
                        None => return Some(None),
                    }
                }
            } else {
                return Some(None);
            }
            Some(add(Object::ItemPredicateBuilder(spec)))
        }
        // shortcut: sub-predicates, data components, and count bounds on ItemPredicate are ignored.
        ("ItemPredicate$Builder", "withSubPredicate" | "hasComponents" | "withCount")
            if matches!(this, Some(Object::ItemPredicateBuilder(_))) =>
        {
            let Some(Object::ItemPredicateBuilder(spec)) = this else {
                return None;
            };
            Some(add(Object::ItemPredicateBuilder(spec)))
        }
        ("ItemPredicate$Builder", "build")
            if matches!(this, Some(Object::ItemPredicateBuilder(_))) =>
        {
            let Some(Object::ItemPredicateBuilder(spec)) = this else {
                return None;
            };
            Some(add(Object::ItemPredicate(spec.borrow().clone())))
        }
        ("ItemPredicate$Builder", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::ItemPredicateBuilder(_)))))
        }
        ("ItemPredicate", "instanceof") => Some(i64::from(matches!(
            this,
            Some(Object::ItemPredicate(_) | Object::Inert)
        ))),
        // The module wraps it in an `Optional`, empty for any item.
        ("ItemPredicate", "items") => match this? {
            Object::ItemPredicate(spec) if spec.items.is_empty() && spec.tags.is_empty() => Some(0),
            Object::ItemPredicate(spec) => Some(add(Object::ItemSet(spec))),
            _ => None,
        },
        ("HolderSet", "size") if matches!(this, Some(Object::ItemSet(_))) => {
            let Some(Object::ItemSet(spec)) = this else { return None };
            Some(set_items(&spec).len() as i64)
        }
        ("Iterable" | "HolderSet", "iterator") if matches!(this, Some(Object::ItemSet(_))) => {
            let Some(Object::ItemSet(spec)) = this else { return None };
            let holders = set_items(&spec).into_iter().map(|id| add(Object::SetHolder(id))).collect();
            let mut iterators = ITERATORS.lock().unwrap_or_else(PoisonError::into_inner);
            iterators.push((holders, 0));
            Some(add(Object::HostIterator(iterators.len() - 1)))
        }
        ("HolderSet", "get") if matches!(this, Some(Object::ItemSet(_))) => {
            let Some(Object::ItemSet(spec)) = this else { return None };
            let id = *set_items(&spec).get(usize::try_from(arguments[0]).ok()?)?;
            Some(add(Object::SetHolder(id)))
        }
        // The item's name, by the translation key it has unless its class says otherwise.
        ("Item", "getDescription" | "getDescriptionId") => {
            let id = item_id(&this?)?;
            let item = Item::from_id(id)?;
            let (namespace, path) = item.registry_key.split_once(':').unwrap_or(("minecraft", item.registry_key));
            let kind = if pumpkin_data::Block::from_item_id(id).is_some() { "block" } else { "item" };
            let key = format!("{kind}.{namespace}.{}", path.replace('/', "."));
            Some(if name == "getDescriptionId" { string(&key) } else { add(super::texts::text(pumpkin_util::text::TextComponent::from_content(pumpkin_util::text::TextContent::Translate { translate: key.into(), bedrock_translate: None, fallback: None, with: Vec::new() }))) })
        }
        ("HolderSet", "unwrapKey") if matches!(this, Some(Object::ItemSet(_))) => {
            let Some(Object::ItemSet(spec)) = this else { return None };
            Some(spec.tags.first().map_or(0, |tag| add(Object::Tag("minecraft:item", tag.clone()))))
        }
        ("HolderSet" | "HolderSet$Named" | "HolderSet$Direct", "instanceof") if matches!(this, Some(Object::ItemSet(_))) => {
            let Some(Object::ItemSet(spec)) = this else { return None };
            Some(i64::from(match class {
                "HolderSet$Named" => !spec.tags.is_empty(),
                "HolderSet$Direct" => spec.tags.is_empty(),
                _ => true,
            }))
        }
        ("Holder" | "Holder$Reference", "value") if matches!(this, Some(Object::SetHolder(_))) => {
            let Some(Object::SetHolder(id)) = this else { return None };
            Some(item_object(Item::from_id(id)?))
        }
        ("Holder$Reference", "instanceof") if matches!(this, Some(Object::SetHolder(_))) => Some(1),
        ("Ingredient", "static.EMPTY") => Some(constant(Object::Ingredient(ItemPredicateSpec::default()), |known| {
            matches!(known, Object::Ingredient(spec) if spec.items.is_empty() && spec.tags.is_empty())
        })),
        ("Ingredient", "of") => {
            let mut spec = ItemPredicateSpec::default();
            if let Some(&word) = arguments.first() {
                if let Some(Object::Tag("minecraft:item", tag)) = argument(word) {
                    spec.tags.push(tag);
                } else {
                    for word in pumpkin_hybrid_compat::aot::general_runtime::read_array(word)? {
                        let of = argument(word)?;
                        let id = match &of {
                            Object::Block(block) => Item::from_registry_key(block.name)?.id,
                            Object::Stack(_) | Object::HandStack(..) => with_stack(&of, |stack| stack.item.id)?,
                            _ => item_id(&of)?,
                        };
                        if id != Item::AIR.id {
                            spec.items.push(Item::from_id(id)?.registry_key.to_owned());
                        }
                    }
                }
            }
            Some(add(Object::Ingredient(spec)))
        }
        ("Ingredient", _) => {
            let Object::Ingredient(spec) = this? else { return Some(None) };
            match name {
                "instanceof" => Some(1),
                "isEmpty" => Some(set_items(&spec).is_empty().into()),
                // `EMPTY` takes an empty stack only.
                "test" => {
                    let id = with_stack(&first()?, |stack| if stack.is_empty() { Item::AIR.id } else { stack.item.id })?;
                    let items = set_items(&spec);
                    Some(if items.is_empty() { id == Item::AIR.id } else { items.contains(&id) }.into())
                }
                "getItems" | "items" => {
                    let stacks: Vec<i64> = set_items(&spec)
                        .into_iter()
                        .filter_map(|id| Some(add(Object::Stack(Rc::new(RefCell::new(ItemStack::new(1, Item::from_id(id)?)))))))
                        .collect();
                    Some(pumpkin_hybrid_compat::aot::general_runtime::object_array(&stacks))
                }
                _ => None,
            }
        }
        ("ItemPredicate", "test") if matches!(this, Some(Object::ItemPredicate(_))) => {
            let Some(Object::ItemPredicate(spec)) = this else {
                return None;
            };
            with_stack(&first()?, |stack| {
                if spec.items.is_empty() && spec.tags.is_empty() {
                    return 1;
                }
                let item_key = normalize_id(stack.item.registry_key);
                if spec.items.iter().any(|k| *k == item_key) {
                    return 1;
                }
                let item_num = stack.item.id;
                let key = pumpkin_data::tag::RegistryKey::Item;
                let in_tag = spec.tags.iter().any(|tag| {
                    pumpkin_data::dynamic_tag::with_ids(key, tag, |ids| ids.contains(&item_num))
                        .or_else(|| {
                            pumpkin_data::tag::get_tag_ids(key, tag).map(|ids| ids.contains(&item_num))
                        })
                        .unwrap_or(false)
                });
                i64::from(in_tag)
            })
        }
        ("ItemSubPredicates", "static.CUSTOM_DATA") => Some(add(Object::Inert)),
        ("ItemCustomDataPredicate", "<init>") => Some(add(Object::Inert)),
        ("DataResult", "result") if this.is_some() => match this? {
            Object::ModDataResult(Some(value)) => Some(add(*value)),
            Object::ModDataResult(None) | Object::DataResult(false) => Some(0),
            Object::DataResult(true) => Some(add(Object::Inert)),
            _ => None,
        },
        ("DataResult", "error") if this.is_some() => match this? {
            Object::ModDataResult(Some(_)) | Object::DataResult(true) => Some(0),
            Object::ModDataResult(None) | Object::DataResult(false) => Some(add(Object::Inert)),
            _ => None,
        },
        ("DataResult", "mapOrElse") if this.is_some() => match this? {
            Object::ModDataResult(Some(value)) => apply_function(arguments[0], add(*value)),
            Object::ModDataResult(None) => apply_function(arguments[1], add(Object::Inert)),
            Object::DataResult(true) => apply_function(arguments[0], add(Object::Inert)),
            Object::DataResult(false) => apply_function(arguments[1], add(Object::Inert)),
            _ => None,
        },
        ("DataResult", "instanceof") => Some(i64::from(matches!(
            this,
            Some(Object::ModDataResult(_) | Object::DataResult(_))
        ))),
        _ => return None,
    };
    answer.map(Some)
}

/// What the mod's hook at `AnvilMenu.createResult`'s return changes for these inputs.
pub(super) fn anvil_result(
    left: &ItemStack,
    right: &ItemStack,
    inventory: &Arc<pumpkin_inventory::player::player_inventory::PlayerInventory>,
) -> AnvilResultChange {
    let (Some(module), Some(injection)) = (MODULE.get(), super::ANVIL_RESULT.get()) else {
        return AnvilResultChange::default();
    };
    // The menu's player, found before the module's lock: the server's player list has its own.
    let player = super::SERVER
        .get()
        .and_then(std::sync::Weak::upgrade)
        .and_then(|server| {
            server
                .get_all_players()
                .into_iter()
                .find(|player| Arc::ptr_eq(&player.inventory, inventory))
        });
    let _one = USES.lock().unwrap_or_else(PoisonError::into_inner);
    let anvil = Rc::new(RefCell::new(Anvil {
        inputs: [left.clone(), right.clone()],
        change: AnvilResultChange::default(),
        player,
    }));
    let words = [
        add(Object::Anvil(anvil.clone())),
        add(Object::Callback(Rc::new(std::cell::Cell::new(false)))),
    ];
    super::run(module, injection, &words);
    let change = anvil.borrow().change;
    change
}

/// A mod item: Pumpkin's use runs the class's compiled `use`.
struct CompiledItem {
    index: usize,
}

const CONTEXT: &str = "Lnet/minecraft/world/item/context/UseOnContext;";
const FINISH: &str = "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/LivingEntity;)Lnet/minecraft/world/item/ItemStack;";
const DURATION: &str = "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/entity/LivingEntity;)I";

thread_local! {
    /// Whether the `finishUsingItem` running left the eating to Minecraft's own.
    static EATS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The registered item's word and the nearest class up its chain that compiles the method.
fn method_of(index: usize, name: &str, descriptor: &str) -> Option<(i64, String)> {
    let module = MODULE.get()?;
    let (class, word) = ITEMS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(index)
        .and_then(|item| Some((item.class.clone(), item.registered?.1)))?;
    let class = std::iter::successors(Some(class.as_str()), |class| module.hosted_super(class))
        .find(|class| module.has(class, name, descriptor))?
        .to_owned();
    Some((word, class))
}

/// Runs a method of a mod's item, when it has it.
fn call_item(index: usize, name: &str, descriptor: &str, words: &[i64]) -> Option<i64> {
    let (word, class) = method_of(index, name, descriptor)?;
    let words: Vec<i64> = std::iter::once(word).chain(words.iter().copied()).collect();
    match MODULE.get()?.call(&class, name, descriptor, &words) {
        Ok((0, result)) => Some(result),
        other => {
            warn(&format!("{class}.{name} falló: {:?}", other.map(|(status, _)| status)));
            None
        }
    }
}

/// `Item.overrideOtherStackedOnMe`: what the item of a slot does when the player clicks on it
/// with the cursor's stack. Whether the click is done.
pub(super) fn clicked_on(player: &dyn InventoryPlayer, held: &mut ItemStack, carried: &mut ItemStack, secondary: bool, allowed: bool) -> bool {
    const CLICKED: &str = "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/inventory/Slot;Lnet/minecraft/world/inventory/ClickAction;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/entity/SlotAccess;)Z";
    const MENUS: &str = "pumpkin/codecs/Menus";
    let index = ITEMS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .position(|item| item.registered.is_some_and(|(id, _)| id == held.item.id));
    let Some(index) = index.filter(|&index| method_of(index, "overrideOtherStackedOnMe", CLICKED).is_some()) else { return false };
    let (Some(module), Some(player)) = (MODULE.get(), player.as_any().downcast_ref::<Player>()) else { return false };
    let Some(player) = player.world().get_player_by_uuid(player.gameprofile.id) else { return false };
    let left = super::reclaimable(module, || together(|| {
        let [slot, cursor] = [&*held, &*carried].map(|stack| add(Object::Stack(Rc::new(RefCell::new(stack.clone())))));
        let told = super::values::helper_of(
            MENUS,
            "clickedOn",
            "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;ZZ)[Ljava/lang/Object;",
            &[slot, cursor, secondary.into(), allowed.into()],
        )?;
        let &[of, action, access, holder] = &*read_array(told)? else { return None };
        if call_item(index, "overrideOtherStackedOnMe", CLICKED, &[slot, cursor, of, action, add(Object::Player(player.clone())), access])? == 0 {
            return None;
        }
        let cursor = super::values::helper_of(MENUS, "cursor", "(Ljava/lang/Object;)Ljava/lang/Object;", &[holder])?;
        Some((with_stack(&argument(slot)?, ItemStack::clone)?, with_stack(&argument(cursor)?, ItemStack::clone)?))
    }));
    let Some((slot, cursor)) = left.ok().flatten() else { return false };
    *held = slot;
    *carried = cursor;
    true
}

/// How many ticks a player uses the stack for: what its class says, or its components.
pub(super) fn use_duration(player: &Arc<Player>, hand: Hand, stack: &ItemStack) -> i32 {
    let index = ITEMS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .position(|item| item.registered.is_some_and(|(id, _)| id == stack.item.id));
    index
        .and_then(|index| {
            let words = [add(in_hand(player, hand)), add(Object::Player(player.clone()))];
            call_item(index, "getUseDuration", DURATION, &words)
        })
        .map_or_else(|| stack.get_max_use_time(), |ticks| ticks as i32)
}

const APPLY: &str = "(Lnet/minecraft/world/level/Level;Lnet/minecraft/world/level/block/entity/SignBlockEntity;ZLnet/minecraft/world/entity/player/Player;)Z";

impl ItemBehaviour for CompiledItem {
    fn is_sign_applicator(&self) -> bool {
        method_of(self.index, "tryApplyToSign", APPLY).is_some()
    }

    fn apply_to_sign(&self, player: &Arc<Player>, sign: &Arc<dyn pumpkin_core::block::entities::BlockEntity>, front: bool) -> bool {
        let run = || {
            let world = player.world();
            let words = [
                add(Object::World(world.clone())),
                add(Object::EngineBlockEntity(sign.clone(), world)),
                front.into(),
                add(Object::Player(player.clone())),
            ];
            call_item(self.index, "tryApplyToSign", APPLY, &words)
        };
        MODULE.get().and_then(|module| super::reclaimable(module, || together(run)).ok().flatten()).is_some_and(|applied| applied & 1 != 0)
    }

    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        cursor: Vector3<f32>,
        _block: &pumpkin_data::Block,
        _server: &pumpkin_core::server::Server,
    ) -> BlockActionResult {
        let descriptor = format!("({CONTEXT})Lnet/minecraft/world/InteractionResult;");
        let (Some(module), Some(player)) = (MODULE.get(), player.world().get_player_by_uuid(player.gameprofile.id)) else {
            return BlockActionResult::Pass;
        };
        if method_of(self.index, "useOn", &descriptor).is_none() {
            return BlockActionResult::Pass;
        }
        let inventory = player.inventory();
        // The engine lends the stack without its hand.
        let hand = if inventory.get_stack_in_hand(Hand::Right).are_equal(item) { Hand::Right } else { Hand::Left };
        let used = super::reclaimable(module, || together(|| {
            let context = super::values::helper(
                "useOn",
                &format!("(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/InteractionHand;Ljava/lang/Object;){CONTEXT}"),
                &[add(Object::Player(player.clone())), super::level::hand(hand), super::blocks::hit(&location, face, &cursor)?],
            )?;
            let used = call_item(self.index, "useOn", &descriptor, &[context])?;
            super::blocks::outcome(used)
        }));
        // The engine writes back the stack it lent.
        *item = inventory.get_stack_in_hand(hand);
        used.ok().flatten().unwrap_or(BlockActionResult::Pass)
    }

    /// Vanilla `LivingEntity.completeUsingItem`, on the last tick, before the engine's own.
    fn on_use_tick(&self, stack: &ItemStack, user: &dyn EntityBase, remaining: i32) {
        if remaining > 1 {
            return;
        }
        let (Some(module), Some(player)) = (
            MODULE.get(),
            user.get_player().and_then(|player| player.world().get_player_by_uuid(player.gameprofile.id)),
        ) else {
            return;
        };
        let hand = player.living_entity.active_hand.lock().unwrap_or_else(PoisonError::into_inner).unwrap_or(Hand::Right);
        let food = stack.get_data_component::<FoodImpl>().is_some();
        EATS.set(false);
        let left = method_of(self.index, "finishUsingItem", FINISH).and_then(|_| {
            super::reclaimable(module, || together(|| {
                let words = [
                    add(in_hand(&player, hand)),
                    add(Object::World(player.world())),
                    add(Object::Player(player.clone())),
                ];
                let left = call_item(self.index, "finishUsingItem", FINISH, &words)?;
                with_stack(&argument(left)?, Clone::clone)
            }))
            .ok()
            .flatten()
        });
        // The engine eats a food, as Minecraft's own `finishUsingItem`; nothing else is consumed
        // but by the mod.
        if food && (left.is_none() || EATS.get()) {
            return;
        }
        if let Some(left) = left {
            player.inventory().set_stack_in_hand(hand, left);
        }
        player.living_entity.clear_active_hand();
    }

    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        _yaw: f32,
        _pitch: f32,
        hand: Hand,
    ) {
        let Some(module) = MODULE.get() else {
            return;
        };
        let Some((class, word)) = ITEMS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(self.index)
            .and_then(|item| Some((item.class.clone(), item.registered?.1)))
        else {
            return;
        };
        // 1.21.1's `use` answers with the stack it leaves; an item may inherit it.
        let held = USE.replace("InteractionResult;", "InteractionResultHolder;");
        let declares = |descriptor: &str| {
            std::iter::successors(Some(class.as_str()), |class| module.hosted_super(class))
                .find(|class| module.has(class, "use", descriptor))
                .map(str::to_owned)
        };
        let (class, descriptor) = match (declares(&held), declares(USE)) {
            (Some(class), _) => (class, held.as_str()),
            (None, Some(class)) => (class, USE),
            (None, None) => return,
        };
        let world = player.world();
        let Some(player) = world.get_player_by_uuid(player.gameprofile.id) else {
            return;
        };
        let _one = USES.lock().unwrap_or_else(PoisonError::into_inner);
        // What it makes may stay in the world, as an entity it throws.
        let result = super::reclaimable(module, || together(|| {
            let words = [
                word,
                add(Object::World(world.clone())),
                add(Object::Player(player.clone())),
                super::level::hand(hand),
            ];
            match module.call(&class, "use", descriptor, &words) {
                Ok((0, result)) if descriptor != USE => {
                    let left = module.call(LEFT.0, LEFT.1, LEFT.2, &[result]).ok()?.1;
                    with_stack(&argument(left)?, |stack| UseResult::Transformed(stack.clone()))
                }
                Ok((0, result)) => match argument(result) {
                    Some(Object::UseResult(result)) => Some(result),
                    _ => None,
                },
                Ok((status, _)) => {
                    warn(&format!("{class}.use terminó con el estado {status}"));
                    None
                }
                Err(error) => {
                    warn(&format!("{class}.use: {error}"));
                    None
                }
            }
        }))
        .ok()
        .flatten();
        // Vanilla `ServerPlayerGameMode.useItem`: a transformed stack replaces the held one.
        if let Some(UseResult::Transformed(stack)) = result {
            player.inventory().set_stack_in_hand(hand, stack);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
