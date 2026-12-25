//! The menus a mod opens and the recipes they craft. Both run in the module with Minecraft's own
//! code (`pumpkin.codecs.Menus`, `pumpkin.codecs.RecipeManager`): the engine's screen here hands
//! the module the player's clicks and shows what it says changed.

use super::{MODULE, Object, add, argument, items, reclaimable, together, values, warn};
use pumpkin_core::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_hybrid_compat::aot::general_runtime::read_array;
use pumpkin_inventory::{
    inventory::{Inventory, SimpleInventory},
    player::player_inventory::PlayerInventory,
    screen_handler::{
        InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenHandlerFactory, ScreenProperty, SharedScreenHandler,
    },
    slot::NormalSlot,
    window_property::PropertyDelegate,
};
use pumpkin_protocol::{codec::var_int::VarInt, java::server::play::SlotActionType, ser::NetworkWriteExt};
use pumpkin_util::text::TextComponent;
use std::{
    any::Any,
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError, Weak},
};

const MENUS: &str = "pumpkin/codecs/Menus";
pub(super) const RECIPES: &str = "pumpkin/codecs/RecipeManager";
const PLAYER: &str = "Lnet/minecraft/world/entity/player/Player;";

/// Vanilla's `Inventory` has the main slots, the armour and the off hand.
const INVENTORY_SIZE: usize = PlayerInventory::OFF_HAND_SLOT + 1;

/// What the module said changed in a menu, until its screen takes it.
#[derive(Default)]
struct Changes {
    /// By slot, -1 the cursor.
    stacks: Vec<(i32, ItemStack)>,
    numbers: Vec<(i32, i32)>,
}

/// By the player's entity id, while the menu is open.
static CHANGES: Mutex<BTreeMap<i32, Changes>> = Mutex::new(BTreeMap::new());

/// Who asked to open or to close a menu within a call of the module. The screen's lock is taken
/// before the module's when a player clicks, so these wait until the call is over.
static ASKED: Mutex<Vec<(Weak<Player>, bool)>> = Mutex::new(Vec::new());

/// A mod's own recipe, read by its serializer's codec; `false` when no serializer has its type.
pub(in super::super) fn load_recipe(id: &str, definition: &serde_json::Value) -> bool {
    let Some(kind) = definition.get("type").and_then(serde_json::Value::as_str) else { return false };
    let Some(module) = MODULE.get() else { return false };
    if !module.has(RECIPES, "put", PUT) || items::lookup_mod_entry("minecraft:recipe_serializer", kind).is_none() {
        return false;
    }
    let read = module
        .in_permanent_arena(|| {
            let words = [add(Object::Identifier(id.to_owned())), super::string(&definition.to_string())];
            values::helper_of(RECIPES, "put", PUT, &words)
        })
        .ok()
        .flatten()
        .is_some();
    if read {
        LOADED.lock().unwrap_or_else(PoisonError::into_inner).push((id.to_owned(), kind.to_owned()));
    }
    read
}

/// The id and the serializer of each recipe of `RecipeManager`, in its order.
static LOADED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

pub(super) fn recipe_kinds() -> Vec<String> {
    LOADED.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(_, kind)| kind.clone()).collect()
}

pub(super) fn recipe_ids() -> Vec<String> {
    LOADED.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(id, _)| id.clone()).collect()
}

/// Whether the player's screen is a mod's menu, which then gets the recipe's ingredients.
pub(super) fn place_recipe(player: &Arc<Player>, window: i32, recipe: &str, all: bool) -> bool {
    let screen = player.current_screen_handler.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(menu) = screen.as_any().downcast_ref::<Screen>() else { return false };
    if i32::from(menu.behaviour.sync_id) == window
        && let Some(index) = recipe_ids().iter().position(|id| id == recipe)
    {
        menu.run("place", &format!("(I{PLAYER}II)V"), true, &[index as i64, all.into()]);
    }
    true
}

const PUT: &str = "(Lnet/minecraft/resources/ResourceLocation;Ljava/lang/String;)V";

/// `Player.openMenu`, answered when the call that asks is over.
pub(super) fn ask(player: &Arc<Player>, provider: i64) -> Option<i64> {
    values::helper_of(MENUS, "ask", "(ILjava/lang/Object;)V", &[player.entity_id().into(), provider])?;
    later(player, true);
    Some(0)
}

pub(super) fn ask_close(player: &Arc<Player>) {
    later(player, false);
}

fn later(player: &Arc<Player>, open: bool) {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner).push((Arc::downgrade(player), open));
}

/// Opens and closes what was asked for. Outside the module's calls: at the start of a tick.
pub(super) fn answer() {
    let asked = std::mem::take(&mut *ASKED.lock().unwrap_or_else(PoisonError::into_inner));
    for (player, open) in asked {
        let Some(player) = player.upgrade() else { continue };
        if !open {
            player.close_handled_screen();
            continue;
        }
        let factory = Factory { player: player.clone(), told: Mutex::new(None) };
        let opened = player.open_handled_screen_with(&factory, None, |id, _, _| {
            let (kind, title) = factory.told.lock().unwrap_or_else(PoisonError::into_inner).take()?;
            let mut bytes = Vec::new();
            bytes.write_var_int(&VarInt(id.into())).ok()?;
            bytes.write_var_int(&VarInt(kind)).ok()?;
            bytes.extend(super::texts::to_bytes(&title));
            super::living::send_raw(&player, "open_screen", &bytes)
        });
        if opened.is_none() {
            CHANGES.lock().unwrap_or_else(PoisonError::into_inner).remove(&player.entity_id());
        }
    }
}

/// `HostLevel.menuSlot` and `menuData`.
pub(super) fn changed(name: &str, words: &[i64]) -> Option<i64> {
    let stack = if name == "menuSlot" { Some(items::with_stack(&argument(words[2])?, Clone::clone)?) } else { None };
    let mut changes = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
    let menu = changes.get_mut(&(words[0] as i32))?;
    match stack {
        Some(stack) => menu.stacks.push((words[1] as i32, stack)),
        None => menu.numbers.push((words[1] as i32, words[2] as i32)),
    }
    Some(0)
}

/// `Player.containerMenu`: the mod's menu, or the player's own.
pub(super) fn current(player: &Arc<Player>) -> i64 {
    let open = CHANGES.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&player.entity_id());
    open.then(|| values::helper_of(MENUS, "current", "(I)Ljava/lang/Object;", &[player.entity_id().into()]))
        .flatten()
        .filter(|menu| *menu != 0)
        .unwrap_or_else(|| add(Object::InventoryMenu(player.clone())))
}

/// Calls one of `Menus`' methods, whose garbage goes with it.
fn call<R>(name: &str, descriptor: &str, words: impl FnOnce() -> Vec<i64>, read: impl FnOnce(i64) -> Option<R>) -> Option<R> {
    reclaimable(MODULE.get()?, || together(|| read(values::helper_of(MENUS, name, descriptor, &words())?)))
        .map_err(|error| warn(&format!("Menús del mod: {name}: {error}")))
        .ok()
        .flatten()
}

struct Factory {
    player: Arc<Player>,
    /// The menu's type for the client and its title.
    told: Mutex<Option<(i32, TextComponent)>>,
}

impl ScreenHandlerFactory for Factory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        _inventory: &Arc<PlayerInventory>,
        _player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let player = &self.player;
        let id = player.entity_id();
        CHANGES.lock().unwrap_or_else(PoisonError::into_inner).insert(id, Changes::default());
        let told = call(
            "open",
            &format!("(II{PLAYER})[Ljava/lang/Object;"),
            || vec![id.into(), sync_id.into(), add(Object::Player(player.clone()))],
            |word| {
                let [kind, title] = read_array(word)?[..] else { return None };
                let Some(Object::ModMenuType(name)) = argument(kind) else { return None };
                let name = if name.contains(':') { name } else { format!("minecraft:{name}") };
                let Some(kind) = crate::multiversion::client_id("minecraft:menu", &name) else {
                    warn(&format!("Menús del mod: {name} sin número para el cliente"));
                    return None;
                };
                Some((kind, super::texts::read(title)?))
            },
        )?;
        *self.told.lock().unwrap_or_else(PoisonError::into_inner) = Some(told);
        let changes = std::mem::take(CHANGES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&id)?);
        let size = changes.stacks.iter().map(|(slot, _)| slot + 1).max().unwrap_or(0) as usize;
        let count = changes.numbers.iter().map(|(index, _)| index + 1).max().unwrap_or(0);
        let mut screen = Screen {
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
            player: Arc::downgrade(player),
            stacks: Arc::new(SimpleInventory::new(size)),
            numbers: Arc::new(Numbers(Mutex::new(vec![0; count as usize]))),
        };
        screen.show(changes);
        for slot in 0..size {
            screen.add_slot(Arc::new(NormalSlot::new(screen.stacks.clone(), slot)));
        }
        for index in 0..count {
            let numbers: Arc<dyn PropertyDelegate> = screen.numbers.clone();
            screen.add_property(ScreenProperty::new(numbers, index as u8));
        }
        Some(Arc::new(Mutex::new(screen)))
    }

    /// The client gets the module's own, in `answer`.
    fn get_display_name(&self) -> TextComponent {
        TextComponent::text("")
    }
}

/// What the client's screen counts with.
struct Numbers(Mutex<Vec<i32>>);

impl PropertyDelegate for Numbers {
    fn get_property(&self, index: i32) -> i32 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(index as usize).copied().unwrap_or(0)
    }

    fn set_property(&self, index: i32, value: i32) {
        if let Some(number) = self.0.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index as usize) {
            *number = value;
        }
    }

    fn get_properties_size(&self) -> i32 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len() as i32
    }
}

/// The engine's side of a mod's menu: a copy of its slots, which only the module changes.
struct Screen {
    behaviour: ScreenHandlerBehaviour,
    player: Weak<Player>,
    stacks: Arc<SimpleInventory>,
    numbers: Arc<Numbers>,
}

impl Screen {
    fn show(&self, changes: Changes) {
        for (slot, stack) in changes.stacks {
            match usize::try_from(slot) {
                Ok(slot) => self.stacks.set_stack(slot, stack),
                Err(_) => *self.behaviour.cursor_stack.lock().unwrap_or_else(PoisonError::into_inner) = stack,
            }
        }
        for (index, value) in changes.numbers {
            self.numbers.set_property(index, value);
        }
    }

    /// Runs `Menus.<name>(player id, player?, …)` and shows what changed.
    fn run(&self, name: &str, descriptor: &str, with_player: bool, rest: &[i64]) -> bool {
        let Some(player) = self.player.upgrade() else { return false };
        let id = player.entity_id();
        let words = || {
            let mut words = vec![id.into()];
            words.extend(with_player.then(|| add(Object::Player(player.clone()))));
            words.extend(rest);
            words
        };
        let answer = call(name, descriptor, words, Some).unwrap_or(0);
        if let Some(changes) = CHANGES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&id).map(std::mem::take) {
            self.show(changes);
        }
        answer & 0xff != 0
    }
}

impl ScreenHandler for Screen {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn can_use(&self, _player: &dyn InventoryPlayer) -> bool {
        self.run("valid", &format!("(I{PLAYER})Z"), true, &[])
    }

    fn on_slot_click(&mut self, slot: i32, button: i32, action: SlotActionType, _player: &dyn InventoryPlayer) {
        // `ClickType`'s order.
        let kind = match action {
            SlotActionType::Pickup => 0,
            SlotActionType::QuickMove => 1,
            SlotActionType::Swap => 2,
            SlotActionType::Clone => 3,
            SlotActionType::Throw => 4,
            SlotActionType::QuickCraft => 5,
            SlotActionType::PickupAll => 6,
        };
        self.run("click", &format!("(I{PLAYER}III)V"), true, &[slot.into(), button.into(), kind]);
    }

    fn on_button_click(&mut self, _player: &dyn InventoryPlayer, button: i32) -> bool {
        self.run("button", &format!("(I{PLAYER}I)Z"), true, &[button.into()])
    }

    /// Each tick, after the engine told the client: what this finds goes with the next one.
    fn send_extension_updates(&mut self) {
        self.run("tick", "(I)V", false, &[]);
    }

    fn on_closed(&mut self, _player: &dyn InventoryPlayer) {
        // The menu gives back what the cursor holds.
        self.run("close", &format!("(I{PLAYER})V"), true, &[]);
        *self.behaviour.cursor_stack.lock().unwrap_or_else(PoisonError::into_inner) = ItemStack::EMPTY.clone();
        if let Some(player) = self.player.upgrade() {
            CHANGES.lock().unwrap_or_else(PoisonError::into_inner).remove(&player.entity_id());
        }
    }

    /// The module's `clicked` moves them.
    fn quick_move(&mut self, _player: &dyn InventoryPlayer, _slot: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }
}

/// A slot of a player's inventory whose stack the module holds: vanilla gives the slot's own
/// object, which its code changes in place.
struct Borrowed {
    player: Arc<Player>,
    slot: usize,
    stack: Rc<RefCell<ItemStack>>,
    /// What the engine's slot had when the module last saw it.
    seen: ItemStack,
}

thread_local! {
    static BORROWED: RefCell<Vec<Borrowed>> = const { RefCell::new(Vec::new()) };
}

fn same(one: &ItemStack, other: &ItemStack) -> bool {
    one.is_empty() && other.is_empty() || one.item_count == other.item_count && one.are_items_and_components_equal(other)
}

/// Writes to the players' slots what the module changed in their stacks, and forgets those the
/// engine changed meanwhile. The outermost call ends with `all`, which forgets every one.
pub(super) fn settle(all: bool) {
    BORROWED.with_borrow_mut(|borrowed| {
        borrowed.retain_mut(|one| {
            let now = one.player.inventory().get_slot(one.slot);
            if !same(&now, &one.seen) {
                return false;
            }
            let stack = one.stack.borrow().clone();
            if !same(&stack, &one.seen) {
                one.player.inventory().set_slot(one.slot, if stack.is_empty() { ItemStack::EMPTY.clone() } else { stack.clone() });
                one.seen = stack;
            }
            !all
        });
    });
}

fn forget(player: &Arc<Player>, slot: usize) {
    BORROWED.with_borrow_mut(|borrowed| borrowed.retain(|one| one.slot != slot || !Arc::ptr_eq(&one.player, player)));
}

fn borrow(player: &Arc<Player>, slot: usize) -> Rc<RefCell<ItemStack>> {
    settle(false);
    BORROWED.with_borrow_mut(|borrowed| {
        if let Some(one) = borrowed.iter().find(|one| one.slot == slot && Arc::ptr_eq(&one.player, player)) {
            return one.stack.clone();
        }
        let seen = player.inventory().get_slot(slot);
        let stack = Rc::new(RefCell::new(seen.clone()));
        if !seen.is_empty() {
            borrowed.push(Borrowed { player: player.clone(), slot, stack: stack.clone(), seen });
        }
        stack
    })
}

fn put(player: &Arc<Player>, slot: usize, object: &Object) -> Option<()> {
    settle(false);
    forget(player, slot);
    let seen = items::with_stack(object, Clone::clone)?;
    player.inventory().set_slot(slot, seen.clone());
    if let Object::Stack(stack) = object
        && !seen.is_empty()
    {
        BORROWED.with_borrow_mut(|borrowed| borrowed.push(Borrowed { player: player.clone(), slot, stack: stack.clone(), seen }));
    }
    Some(())
}

/// A player's `Inventory`, also as the `Container` a menu's slots name.
fn inventory(player: &Arc<Player>, name: &str, descriptor: &str, arguments: &[i64]) -> Option<i64> {
    let slot = || usize::try_from(arguments[0] as i32).ok();
    Some(match name {
        "get.player" => add(Object::Player(player.clone())),
        "get.items" => values::helper_of(
            "pumpkin/codecs/Inventory",
            "items",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[add(Object::Inventory(player.clone()))],
        )?,
        "getContainerSize" => INVENTORY_SIZE as i64,
        "getItem" => add(Object::Stack(borrow(player, slot()?))),
        "setItem" => {
            put(player, slot()?, &argument(arguments[1])?)?;
            0
        }
        "removeItem" if descriptor.starts_with("(II)") => {
            let stack = borrow(player, slot()?);
            let count = (arguments[1] as i32).clamp(0, stack.borrow().item_count.into()) as u8;
            let taken = if count == 0 { ItemStack::EMPTY.clone() } else { stack.borrow_mut().split(count) };
            settle(false);
            add(Object::Stack(Rc::new(RefCell::new(taken))))
        }
        "removeItemNoUpdate" => {
            let slot = slot()?;
            let stack = borrow(player, slot);
            forget(player, slot);
            player.inventory().set_slot(slot, ItemStack::EMPTY.clone());
            add(Object::Stack(stack))
        }
        "isEmpty" => {
            settle(false);
            (0..INVENTORY_SIZE).all(|slot| player.inventory().get_slot(slot).is_empty()).into()
        }
        "clearContent" => {
            BORROWED.with_borrow_mut(|borrowed| borrowed.retain(|one| !Arc::ptr_eq(&one.player, player)));
            for slot in 0..INVENTORY_SIZE {
                player.inventory().set_slot(slot, ItemStack::EMPTY.clone());
            }
            0
        }
        "add" if descriptor == "(Lnet/minecraft/world/item/ItemStack;)Z" => {
            settle(false);
            items::change_stack(&argument(arguments[0])?, |stack| player.inventory().insert_stack_anywhere(stack))?.into()
        }
        "placeItemBackInInventory" => {
            settle(false);
            let left = items::change_stack(&argument(arguments[0])?, |stack| {
                player.inventory().insert_stack_anywhere(stack);
                std::mem::replace(stack, ItemStack::EMPTY.clone())
            })?;
            if !left.is_empty() {
                player.drop_item(left);
            }
            0
        }
        "getFreeSlot" => {
            settle(false);
            (0..PlayerInventory::MAIN_SIZE)
                .find(|&slot| player.inventory().get_slot(slot).is_empty())
                .map_or(-1, |slot| slot as i64)
        }
        // `Container`'s defaults: any stack, by anyone, up to 99.
        "getMaxStackSize" if arguments.is_empty() => 99,
        "getMaxStackSize" => items::with_stack(&argument(arguments[0])?, |stack| i64::from(stack.get_max_stack_size()))?,
        "stillValid" | "canPlaceItem" | "canTakeItem" => 1,
        "setChanged" | "startOpen" | "stopOpen" => 0,
        "instanceof" => 1,
        _ => return None,
    })
}

pub(super) fn serve(
    (class, name, descriptor): (&str, &str, &str),
    this: Option<&Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    Some(match (class, name, this) {
        ("Inventory" | "Container", "instanceof", Some(Object::Inventory(_))) => Some(1),
        ("Container", "instanceof", Some(Object::Entity(_) | Object::Player(_) | Object::World(_) | Object::Stack(_))) => Some(0),
        ("Inventory" | "Container", _, Some(Object::Inventory(player))) => return inventory(player, name, descriptor, arguments).map(Some),
        // The engine's own menus tell the client each tick.
        ("AbstractContainerMenu" | "InventoryMenu", "broadcastChanges", Some(Object::InventoryMenu(_))) => Some(0),
        ("AbstractContainerMenu" | "InventoryMenu", "instanceof", Some(Object::InventoryMenu(_))) => Some(1),
        // Companions answer what is asked of it.
        ("Level" | "ServerLevel" | "MinecraftServer", "getRecipeManager" | "recipeAccess", _) => Some(super::constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // The recipes a mod's mixin gives a menu's slot, which are the level's.
        (_, field, Some(Object::Inert)) if field.starts_with("get.") && descriptor.ends_with("Lnet/minecraft/world/item/crafting/RecipeManager;") => {
            Some(super::constant(Object::Inert, |known| matches!(known, Object::Inert)))
        }
        ("Level" | "ServerLevel", "enabledFeatures", _) | ("FeatureFlags", "static.VANILLA_SET" | "static.DEFAULT_FLAGS", _) => Some(super::constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // shortcut: where a pot leaves its empty bottles: none, so they drop before it; give the
        // container behind when hoppers and mods' containers know each other.
        ("HopperBlockEntity", "getContainerAt", _) => Some(0),
        // The recipe book of a mod's recipes comes with their sync.
        ("ServerPlayer" | "Player", "awardRecipes" | "triggerRecipeCrafted", _) => Some(0),
        ("ServerPlayer" | "Player", "getRecipeBook", _) => Some(super::constant(Object::Inert, |known| matches!(known, Object::Inert))),
        // `recipe_book` lets through only the recipes the player knows.
        ("ServerRecipeBook" | "RecipeBook", "contains", Some(Object::Inert)) => Some(1),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_s_screen_shows_what_the_module_says_changed() {
        use pumpkin_data::item::Item;
        let screen = Screen {
            behaviour: ScreenHandlerBehaviour::new(1, None),
            player: Weak::new(),
            stacks: Arc::new(SimpleInventory::new(2)),
            numbers: Arc::new(Numbers(Mutex::new(vec![0; 1]))),
        };
        screen.show(Changes {
            stacks: vec![(1, ItemStack::new(3, &Item::STONE)), (-1, ItemStack::new(2, &Item::DIRT)), (7, ItemStack::new(1, &Item::DIRT))],
            numbers: vec![(0, 40), (9, 1)],
        });
        assert!(screen.stacks.get_stack(0).is_empty());
        assert_eq!(screen.stacks.get_stack(1).item_count, 3);
        assert_eq!(screen.behaviour.cursor_stack.lock().unwrap().item_count, 2);
        assert_eq!((screen.numbers.get_property(0), screen.numbers.get_property(9)), (40, 0));
    }
}
