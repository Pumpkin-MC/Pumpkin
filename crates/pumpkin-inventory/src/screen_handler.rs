//! Screen handler module.
//!
//! This module defines the core screen handler system for container UIs.
//! A screen handler manages the server-side state of a container interface,
//! handling slot layout, click processing, item transfer, and synchronization
//! with the client.
//!
//! # Core Components
//!
//! - [`ScreenHandler`] - The main trait for container screen handlers
//! - [`ScreenHandlerBehaviour`] - Shared state for all screen handlers
//! - [`InventoryPlayer`] - Interface for player interactions with containers
//! - [`ScreenProperty`] - Container UI properties (progress bars, etc.)
//!
//! # Screen Handler Lifecycle
//!
//! 1. Creation - Screen handler is created with slots and sync ID
//! 2. Opening - Player opens the container, sync handler attaches
//! 3. Interaction - Click packets are processed, items move between slots
//! 4. Closing - Container closes, cursor item is dropped/given to player
//!
//! # Slot Indexing
//!
//! Slots are indexed from 0 within each screen handler. Special values:
//! - `-1` - Cursor slot (held item)
//! - `-999` - Outside inventory (drop to world)

use crate::{
    container_click::MouseClick,
    player::player_inventory::PlayerInventory,
    slot::{NormalSlot, Slot},
    sync_handler::{ScreenPacket, ScreenUpdateContext, SyncHandler, TrackedStack},
};
use crate::{
    inventory::{ComparableInventory, Inventory},
    window_property::PropertyDelegate,
};
use pumpkin_data::data_component_impl::BundleContentsImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{
    Enchantment, data_component_impl::EquipmentSlot, screen::WindowType, sound::Sound,
    statistic::StatisticCategory,
};
use pumpkin_protocol::{
    codec::item_stack_seralizer::OptionalItemStackHash,
    java::{
        client::play::{
            CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
            CSetPlayerInventory, CSetSelectedSlot,
        },
        server::play::SlotActionType,
    },
};
use pumpkin_util::text::TextComponent;

/// Offhand slot of the player screen handler
pub const OFF_HAND_SCREEN_SLOT: i32 = 45;

/// Equipment slot behind a player screen handler slot (armor 5-8, offhand 45)
#[must_use]
pub const fn player_screen_equipment_slot(screen_slot: usize) -> Option<EquipmentSlot> {
    match screen_slot {
        5 => Some(EquipmentSlot::HEAD),
        6 => Some(EquipmentSlot::CHEST),
        7 => Some(EquipmentSlot::LEGS),
        8 => Some(EquipmentSlot::FEET),
        45 => Some(EquipmentSlot::OFF_HAND),
        _ => None,
    }
}
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::{any::Any, collections::HashMap, sync::Arc};
use tracing::warn;

/// Slot index indicating a click outside the inventory.
const SLOT_INDEX_OUTSIDE: i32 = -999;

/// A tracked property for container UI elements.
///
/// Properties are used to synchronize UI state like furnace progress bars,
/// enchantment levels, and other visual indicators between server and client.
pub struct ScreenProperty {
    old_value: i32,
    index: u8,
    value: Arc<dyn PropertyDelegate>,
}

impl ScreenProperty {
    /// Creates a new screen property.
    ///
    /// # Arguments
    /// - `value` - The property delegate that holds the actual value
    /// - `index` - The property index for multi-value delegates
    pub fn new(value: Arc<dyn PropertyDelegate>, index: u8) -> Self {
        Self {
            old_value: value.get_property(i32::from(index)),
            index,
            value,
        }
    }

    /// Gets the current property value.
    #[must_use]
    pub fn get(&self) -> i32 {
        self.value.get_property(i32::from(self.index))
    }

    /// Sets the property value.
    pub fn set(&mut self, value: i32) {
        self.value.set_property(i32::from(self.index), value);
    }

    /// Checks if the value has changed since the last check.
    ///
    /// Updates the old value to the current value.
    pub fn has_changed(&mut self) -> bool {
        let value = self.get();
        let has_changed = !value.eq(&self.old_value);
        self.old_value = value;
        has_changed
    }
}

/// Interface for player interactions with containers.
///
/// This trait abstracts the player's ability to:
/// - Drop items into the world
/// - Receive inventory packets
/// - Change equipment
/// - Receive experience
///
/// Implementors are typically player entities that can open containers.
pub trait InventoryPlayer: Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;
    /// Drops an item into the world.
    ///
    /// # Arguments
    /// - `item` - The item to drop
    /// - `retain_ownership` - If true, the player keeps ownership (for pickup delay)
    fn drop_item(&self, item: ItemStack, retain_ownership: bool);

    /// Gets the player's inventory.
    fn get_inventory(&self) -> Arc<PlayerInventory>;

    /// Checks if the player has infinite materials (creative mode).
    fn has_infinite_materials(&self) -> bool;

    /// Checks if the player is in creative mode.
    fn is_creative(&self) -> bool;

    /// Checks if the player is in spectator mode.
    fn is_spectator(&self) -> bool {
        false
    }

    /// Gets the player's experience level.
    fn experience_level(&self) -> i32;

    /// Adds or removes experience levels.
    fn add_experience_levels(&self, levels: i32);

    /// Gets the player's enchantment seed.
    fn enchantment_seed(&self) -> i32;

    /// Sets the player's enchantment seed.
    fn set_enchantment_seed(&self, seed: i32);

    /// Sends a full container content packet.
    fn enqueue_inventory_packet(
        &self,
        packet: &CSetContainerContent,
        window_type: Option<WindowType>,
    );

    /// Sends a single slot update packet.
    fn enqueue_slot_packet(
        &self,
        packet: &CSetContainerSlot,
        window_type: Option<WindowType>,
        total_slots: usize,
    );

    /// Sends a cursor item update packet.
    fn enqueue_cursor_packet(&self, packet: &CSetCursorItem);

    /// Sends a property update packet.
    fn enqueue_property_packet(
        &self,
        packet: &CSetContainerProperty,
        window_type: Option<WindowType>,
    );

    /// Implementations that invoke callbacks must override this method and
    /// acquire the delivery guard after callbacks, immediately before enqueue.
    fn enqueue_screen_packet(
        &self,
        packet: ScreenPacket<'_>,
        is_current: Option<ScreenUpdateContext<'_>>,
    ) {
        let _delivery = match is_current {
            Some(context) => match context.lock_if_current() {
                Some(guard) => Some(guard),
                None => return,
            },
            None => None,
        };
        match packet {
            ScreenPacket::Content(packet, window) => self.enqueue_inventory_packet(&packet, window),
            ScreenPacket::Slot(packet, window, slots) => {
                self.enqueue_slot_packet(&packet, window, slots);
            }
            ScreenPacket::Cursor(packet) => self.enqueue_cursor_packet(&packet),
            ScreenPacket::Property(packet, window) => self.enqueue_property_packet(&packet, window),
        }
    }

    /// Sends a player inventory slot update.
    fn enqueue_slot_set_packet(&self, packet: &CSetPlayerInventory);

    /// Whether authoritative inventory packets distinguish otherwise equal stacks by network ID.
    fn uses_stack_network_ids(&self) -> bool {
        false
    }

    /// Sends a selected slot update.
    fn enqueue_set_held_item_packet(&self, packet: &CSetSelectedSlot);

    /// Sends an equipment change packet.
    fn enqueue_equipment_change(&self, slot: &EquipmentSlot, stack: &ItemStack);

    fn enqueue_equipment_transition(
        &self,
        slot: &EquipmentSlot,
        _previous: &ItemStack,
        stack: &ItemStack,
    ) {
        self.enqueue_equipment_change(slot, stack);
    }

    /// Awards experience points to the player (used for furnace smelting, etc.)
    fn award_experience(&self, amount: i32);

    /// Increments a statistic for the player.
    fn increment_stat(&self, category: StatisticCategory, stat_id: i32, amount: i32);

    /// Plays a block sound at the open container position.
    fn play_block_sound(&self, sound: Sound, pitch: f32);

    /// Fires a prepare item enchant event. Returns true if cancelled.
    fn fire_prepare_item_enchant_event(
        &self,
        _item: &ItemStack,
        _level_requirements: &mut [i32; 3],
        _enchantment_id: &mut [i32; 3],
        _enchantment_level: &mut [i32; 3],
        _bookshelf_count: i32,
    ) -> bool {
        false
    }

    /// Fires an enchant item event. Returns true if cancelled.
    fn fire_enchant_item_event(
        &self,
        _item: &ItemStack,
        _option: i32,
        _exp_level_cost: i32,
        _enchantments_to_add: &mut Vec<(&'static Enchantment, i32)>,
    ) -> bool {
        false
    }

    /// Closes the player's current handled screen.
    fn close_screen_handler(&self) {}

    /// Performs anvil block damage and plays anvil sound events.
    fn use_anvil(&self) {}

    /// Performs grindstone experience drop and plays grindstone sound events.
    fn use_grindstone(&self, _xp_amount: i32) {}

    /// Called when the player successfully enchants an item in an enchanting table.
    fn on_enchanted_item(&self, _levels: i32) {}

    /// Called when the player takes a crafted item from a crafting result slot.
    fn on_recipe_crafted(&self, _item: &ItemStack) {}

    /// Called when the player takes a brewed potion from a brewing stand potion slot.
    fn on_brewed_potion(&self) {}

    fn game_time(&self) -> i64 {
        0
    }

    fn sync_container_world_event(&self, _event: pumpkin_data::world::WorldEvent) {}

    fn on_crafted_post_process(&self, _stack: &mut ItemStack) {}

    fn map_state(&self, _map_id: i32) -> Option<(bool, i8)> {
        None
    }
}

/// Gives a stack to the player or drops it if inventory is full.
///
/// Tries to insert the stack into the player's inventory first,
/// and drops it in the world if there's no room.
pub fn offer_or_drop_stack(player: &dyn InventoryPlayer, stack: ItemStack) {
    // TODO: Super weird disconnect logic in vanilla, investigate this later
    player.get_inventory().offer_or_drop_stack(stack, player);
}

/// The main trait for container screen handlers.
///
/// Screen handlers manage the server-side state of container UIs like chests,
/// furnaces, crafting tables, etc. They handle:
/// - Slot layout and management
/// - Click processing
/// - Item transfer logic (shift-click)
/// - Client synchronization
///
/// # Implementation
///
/// Implementors must provide:
/// - [`get_behaviour`](ScreenHandler::get_behaviour) and [`get_behaviour_mut`](ScreenHandler::get_behaviour_mut)
/// - [`quick_move`](ScreenHandler::quick_move) for shift-click behavior
/// - [`as_any`](ScreenHandler::as_any) for downcasting
// ScreenHandler.java
// TODO: Fully implement this
pub trait ScreenHandler: Send + Sync {
    // --- Synchronous Methods ---

    /// Gets the window type for this screen handler.
    fn window_type(&self) -> Option<WindowType> {
        self.get_behaviour().window_type
    }

    /// Returns this screen handler as an Any reference.
    fn as_any(&self) -> &dyn Any;

    /// Returns this screen handler as a mutable Any reference.
    fn as_any_mut(&mut self) -> &mut dyn Any;

    /// Gets the sync ID for this screen handler.
    fn sync_id(&self) -> u8 {
        self.get_behaviour().sync_id
    }

    /// Checks if the player can use this container.
    fn can_use(&self, _player: &dyn InventoryPlayer) -> bool {
        true
    }

    /// Gets a reference to the screen handler behaviour.
    fn get_behaviour(&self) -> &ScreenHandlerBehaviour;

    /// Gets a mutable reference to the screen handler behaviour.
    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour;

    /// Adds a slot to this screen handler.
    ///
    /// Assigns an ID and sets up tracking for the slot.
    fn add_slot(&mut self, slot: Arc<dyn Slot>) -> Arc<dyn Slot> {
        let behaviour = self.get_behaviour_mut();
        slot.set_id(behaviour.slots.len());
        behaviour.slots.push(slot.clone());
        behaviour.tracked_stacks.push(ItemStack::EMPTY.clone());
        behaviour.previous_tracked_stacks.push(TrackedStack::EMPTY);

        slot
    }

    /// Adds hotbar slots (0-8) from the player inventory.
    fn add_player_hotbar_slots(&mut self, player_inventory: &Arc<dyn Inventory>) {
        for i in 0..9 {
            self.add_slot(Arc::new(NormalSlot::new(player_inventory.clone(), i)));
        }
    }

    /// Adds main inventory slots (9-35) from the player inventory.
    fn add_player_inventory_slots(&mut self, player_inventory: &Arc<dyn Inventory>) {
        for i in 0..3 {
            for j in 0..9 {
                self.add_slot(Arc::new(NormalSlot::new(
                    player_inventory.clone(),
                    j + (i + 1) * 9,
                )));
            }
        }
    }

    /// Adds all player inventory slots (main + hotbar).
    fn add_player_slots(&mut self, player_inventory: &Arc<dyn Inventory>) {
        self.add_player_inventory_slots(player_inventory);
        self.add_player_hotbar_slots(player_inventory);
    }

    /// Records a received hash for a slot (for sync tracking).
    fn set_received_hash(&mut self, slot: usize, hash: OptionalItemStackHash) {
        let behaviour = self.get_behaviour_mut();
        if slot < behaviour.previous_tracked_stacks.len() {
            behaviour.previous_tracked_stacks[slot].set_received_hash(hash);
        } else {
            warn!(
                "Incorrect slot index: {} available slots: {}",
                slot,
                behaviour.previous_tracked_stacks.len()
            );
        }
    }

    /// Records a received stack for a slot (for sync tracking).
    fn set_received_stack(&mut self, slot: usize, stack: ItemStack) {
        let behaviour = self.get_behaviour_mut();
        behaviour.previous_tracked_stacks[slot].set_received_stack(stack);
        behaviour.invalidate_sync();
    }

    /// Records a received cursor hash (for sync tracking).
    fn set_received_cursor_hash(&mut self, hash: OptionalItemStackHash) {
        let behaviour = self.get_behaviour_mut();
        behaviour.previous_cursor_stack.set_received_hash(hash);
    }

    /// Adds a property to track.
    fn add_property(&mut self, property: ScreenProperty) {
        let behaviour = self.get_behaviour_mut();
        behaviour.properties.push(property);
        behaviour.tracked_property_values.push(0);
    }

    /// Adds multiple properties to track.
    fn add_properties(&mut self, properties: Vec<ScreenProperty>) {
        for property in properties {
            self.add_property(property);
        }
    }

    /// Called when the container is closed by the player.
    ///
    /// Default implementation drops the cursor item.
    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
    }

    /// Default close behavior - drops the cursor item.
    fn default_on_closed(&mut self, player: &dyn InventoryPlayer) {
        let behaviour = self.get_behaviour_mut();

        let mut cursor_stack_lock = behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if !cursor_stack_lock.is_empty() {
            offer_or_drop_stack(player, cursor_stack_lock.clone());
            *cursor_stack_lock = ItemStack::EMPTY.clone();
        }
    }

    /// Drops all items from an inventory into the world.
    fn drop_inventory(&self, player: &dyn InventoryPlayer, inventory: Arc<dyn Inventory>) {
        for i in 0..inventory.size() {
            offer_or_drop_stack(player, inventory.remove_stack(i));
        }
    }

    /// Copies tracked slot state from another screen handler.
    ///
    /// Used when reopening a container to restore previous state.
    fn copy_shared_slots(&mut self, other: Arc<Mutex<dyn ScreenHandler>>) {
        let mut table: HashMap<ComparableInventory, HashMap<usize, usize>> = HashMap::new();
        let other_binding = other
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let other_behaviour = other_binding.get_behaviour();

        for (i, other_slot) in other_behaviour.slots.iter().enumerate() {
            let mut hash_map = HashMap::new();
            hash_map.insert(other_slot.get_index(), i);
            table.insert(
                ComparableInventory(other_slot.get_inventory().clone()),
                hash_map,
            );
        }

        for i in 0..self.get_behaviour().slots.len() {
            let slot = self.get_behaviour().slots[i].clone();
            let inventory = slot.get_inventory();
            let index = slot.get_index();

            if let Some(hash_map) = table.get(&ComparableInventory(inventory.clone()))
                && let Some(other_index) = hash_map.get(&index)
            {
                self.get_behaviour_mut().tracked_stacks[i] =
                    other_behaviour.tracked_stacks[*other_index].clone();
                self.get_behaviour_mut().previous_tracked_stacks[i] =
                    other_behaviour.previous_tracked_stacks[*other_index].clone();
            }
        }
    }

    /// Synchronizes the full state to the client.
    ///
    /// Captures current slot states and sends a full update packet.
    fn sync_state(&mut self) {
        let behaviour = self.get_behaviour_mut();
        behaviour.needs_full_sync = false;
        let mut previous_tracked_stacks = Vec::new();

        for i in 0..behaviour.slots.len() {
            let stack = behaviour.slots[i].get_cloned_stack();
            previous_tracked_stacks.push(stack.clone());
            behaviour.previous_tracked_stacks[i].set_received_stack(stack);
        }

        let cursor_stack = behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        behaviour
            .previous_cursor_stack
            .set_received_stack(cursor_stack.clone());

        for i in 0..behaviour.properties.len() {
            let property_val = behaviour.properties[i].get();
            behaviour.tracked_property_values[i] = property_val;
        }

        let next_revision = behaviour.next_revision();

        if let Some(sync_handler) = behaviour.sync_handler.as_ref() {
            sync_handler.update_state(
                behaviour,
                &previous_tracked_stacks,
                &cursor_stack,
                &behaviour.tracked_property_values,
                next_revision,
            );
        }
    }

    /// Adds a listener for slot and property changes.
    fn add_listener(&mut self, listener: Arc<dyn ScreenHandlerListener>) {
        self.get_behaviour_mut().listeners.push(listener);
        self.send_content_updates();
    }

    /// Attaches a sync handler and performs initial sync.
    fn update_sync_handler(&mut self, sync_handler: Arc<SyncHandler>) {
        let behaviour = self.get_behaviour_mut();
        behaviour.sync_handler = Some(sync_handler);
        self.sync_state();
    }

    /// Sends all updates to the client.
    ///
    /// Updates tracked slots and properties.
    fn update_to_client(&mut self) {
        for i in 0..self.get_behaviour().slots.len() {
            let behaviour = self.get_behaviour_mut();
            let slot = behaviour.slots[i].clone();
            let stack = slot.get_cloned_stack();
            self.update_tracked_slot(i, stack);
        }

        let behaviour = self.get_behaviour_mut();
        let mut prop_vec = vec![];
        for (idx, prop) in behaviour.properties.iter_mut().enumerate() {
            let value = prop.get();
            if prop.has_changed() {
                prop_vec.push((idx, value));
            }
        }

        for (idx, value) in prop_vec {
            self.update_tracked_properties(idx as i32, value);
        }

        self.sync_state();
    }

    /// Updates a tracked property value.
    fn update_tracked_properties(&mut self, idx: i32, value: i32) {
        let behaviour = self.get_behaviour_mut();
        for listener in &behaviour.listeners {
            listener.on_property_update(behaviour, idx as u8, value);
        }
    }

    /// Checks if a property needs to be synced to the client.
    fn check_property_updates(&mut self, idx: i32, value: i32) {
        let behaviour = self.get_behaviour_mut();
        if !behaviour.disable_sync
            && let Some(old_value) = behaviour.tracked_property_values.get_mut(idx as usize)
            && *old_value != value
        {
            *old_value = value;
            if let Some(ref sync_handler) = behaviour.sync_handler {
                sync_handler.update_property(behaviour, idx, value);
            }
        }
    }

    /// Updates the tracked state of a slot.
    fn update_tracked_slot(&mut self, slot: usize, stack: ItemStack) {
        let behaviour = self.get_behaviour_mut();
        let other_stack = &behaviour.tracked_stacks[slot];
        if !other_stack.are_equal(&stack) {
            behaviour.tracked_stacks[slot] = stack.clone();

            for listener in &behaviour.listeners {
                listener.on_slot_update(behaviour, slot as u8, stack.clone());
            }
        }
    }

    /// Checks if a slot needs to be synced to the client.
    fn check_slot_updates(&mut self, slot: usize, stack: ItemStack) {
        let behaviour = self.get_behaviour_mut();
        if !behaviour.disable_sync {
            let prev_stack = &mut behaviour.previous_tracked_stacks[slot];

            let compare_uid = behaviour
                .sync_handler
                .as_ref()
                .is_some_and(|sync| sync.uses_stack_network_ids());
            if !prev_stack.is_in_sync_with_identity(&stack, compare_uid) {
                prev_stack.set_received_stack(stack.clone());
                let next_revision = behaviour.next_revision();
                if let Some(sync_handler) = behaviour.sync_handler.as_ref() {
                    sync_handler.update_slot(behaviour, slot, &stack, next_revision);
                }
            }
        }
    }

    /// Checks if the cursor stack needs to be synced.
    fn check_cursor_stack_updates(&mut self) {
        let behaviour = self.get_behaviour_mut();
        if !behaviour.disable_sync {
            let cursor_stack = behaviour
                .cursor_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let compare_uid = behaviour
                .sync_handler
                .as_ref()
                .is_some_and(|sync| sync.uses_stack_network_ids());
            if !behaviour
                .previous_cursor_stack
                .is_in_sync_with_identity(&cursor_stack, compare_uid)
            {
                behaviour
                    .previous_cursor_stack
                    .set_received_stack(cursor_stack.clone());
                if let Some(sync_handler) = behaviour.sync_handler.as_ref() {
                    sync_handler.update_cursor_stack(behaviour, &cursor_stack);
                }
            }
        }
    }

    /// Sends all content updates to listeners and sync handler.
    fn send_content_updates(&mut self) {
        if self.get_behaviour().needs_full_sync && !self.get_behaviour().disable_sync {
            self.update_to_client();
            return;
        }
        let slots_len = self.get_behaviour().slots.len();

        for i in 0..slots_len {
            let slot = self.get_behaviour().slots[i].clone();
            let stack = slot.get_cloned_stack();

            self.update_tracked_slot(i, stack.clone());
            self.check_slot_updates(i, stack);
        }

        self.check_cursor_stack_updates();

        let behaviour = self.get_behaviour_mut();
        let mut prop_vec = vec![];
        for (idx, prop) in behaviour.properties.iter_mut().enumerate() {
            let value = prop.get();
            prop_vec.push((idx, value, prop.has_changed()));
        }

        for (idx, value, changed) in prop_vec {
            if changed {
                self.update_tracked_properties(idx as i32, value);
            }
            self.check_property_updates(idx as i32, value);
        }
    }

    /// Checks if a slot index is valid.
    fn is_slot_valid(&self, slot: i32) -> bool {
        slot == -1 || slot == -999 || slot < self.get_behaviour().slots.len() as i32
    }

    /// Disables synchronization (for batch operations).
    fn disable_sync(&mut self) {
        let behaviour = self.get_behaviour_mut();
        behaviour.disable_sync = true;
    }

    /// Re-enables synchronization.
    fn enable_sync(&mut self) {
        let behaviour = self.get_behaviour_mut();
        behaviour.disable_sync = false;
    }

    /// Gets the screen handler slot index for an inventory slot.
    fn get_slot_index(&self, inventory: &Arc<dyn Inventory>, slot: usize) -> Option<usize> {
        (0..self.get_behaviour().slots.len()).find(|&i| {
            Arc::ptr_eq(&self.get_behaviour().slots[i].get_inventory(), inventory)
                && self.get_behaviour().slots[i].get_index() == slot
        })
    }

    /// Performs a quick move (shift-click) from a slot.
    ///
    /// Must be implemented by concrete screen handlers to define
    /// where items go when shift-clicked from specific slots.
    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack;

    /// Handles a button click event (e.g., enchantment selection, beacon effects).
    fn on_button_click(&mut self, _player: &dyn InventoryPlayer, _button_id: i32) -> bool {
        false
    }

    /// Inserts an item into a range of slots.
    ///
    /// First tries to stack with existing items, then fills empty slots.
    fn insert_item(
        &mut self,
        stack: &mut ItemStack,
        start_index: i32,
        end_index: i32,
        from_last: bool,
    ) -> bool {
        let mut success = false;
        let mut current_index = if from_last {
            end_index - 1
        } else {
            start_index
        };

        if stack.is_stackable() {
            while !stack.is_empty()
                && (if from_last {
                    current_index >= start_index
                } else {
                    current_index < end_index
                })
            {
                let slot = self.get_behaviour().slots[current_index as usize].clone();
                let mut slot_stack = slot.get_stack();

                if self.get_behaviour().can_put_in_slot(current_index as usize)
                    && !slot_stack.is_empty()
                    && slot_stack.are_items_and_components_equal(stack)
                {
                    let combined_count = slot_stack.item_count + stack.item_count;
                    let max_slot_count = slot.get_max_item_count_for_stack(&slot_stack);
                    if combined_count <= max_slot_count {
                        stack.set_count(0);
                        slot_stack.set_count(combined_count);
                        slot.set_stack(slot_stack);
                        success = true;
                    } else if slot_stack.item_count < max_slot_count {
                        stack.decrement(max_slot_count - slot_stack.item_count);
                        slot_stack.set_count(max_slot_count);
                        slot.set_stack(slot_stack);
                        success = true;
                    }
                }

                if from_last {
                    current_index -= 1;
                } else {
                    current_index += 1;
                }
            }
        }

        if !stack.is_empty() {
            if from_last {
                current_index = end_index - 1;
            } else {
                current_index = start_index;
            }

            while if from_last {
                current_index >= start_index
            } else {
                current_index < end_index
            } {
                let slot = self.get_behaviour().slots[current_index as usize].clone();
                let slot_stack = slot.get_stack();

                if self.get_behaviour().can_put_in_slot(current_index as usize)
                    && slot_stack.is_empty()
                    && slot.can_insert(stack)
                {
                    let max_count = slot.get_max_item_count_for_stack(stack);
                    slot.set_stack(stack.split(max_count.min(stack.item_count)));
                    slot.mark_dirty();
                    success = true;
                    break;
                }

                if from_last {
                    current_index -= 1;
                } else {
                    current_index += 1;
                }
            }
        }

        success
    }

    /// Toggles the selected item index on a bundle in `slot_index` (`AbstractContainerMenu.setSelectedBundleItemIndex`).
    fn set_selected_bundle_item_index(&mut self, slot_index: i32, selected_item_index: i32) {
        let Ok(slot_index) = usize::try_from(slot_index) else {
            return;
        };
        let slots = &self.get_behaviour().slots;
        if slot_index >= slots.len() {
            return;
        }
        let slot = slots[slot_index].clone();
        let mut stack = slot.get_stack();
        if slot_index < self.get_behaviour().vehicle_slots {
            update_vehicle_bundle(slot.as_ref(), &stack, |bundle| {
                bundle.toggle_selected_item(selected_item_index);
                true
            });
            return;
        }
        if stack.get_data_component::<BundleContentsImpl>().is_none() {
            return;
        }
        if let Some(bundle) = stack.get_data_component_mut::<BundleContentsImpl>() {
            bundle.toggle_selected_item(selected_item_index);
            slot.get_inventory().set_stack(slot.get_index(), stack);
        }
    }

    /// Handles a slot click event.
    ///
    /// Override for custom click handling. Return true to prevent default handling.
    fn handle_slot_click(
        &self,
        _player: &dyn InventoryPlayer,
        _click_type: MouseClick,
        _slot: Arc<dyn Slot>,
        _slot_stack: ItemStack,
        _cursor_stack: ItemStack,
    ) -> bool {
        // TODO: required for bundle in the future
        false
    }

    /// Cancels any client-side changes and resynchronizes the state.
    fn cancel(&mut self) {
        self.sync_state();
    }

    /// Public entry point for slot click handling.
    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        self.internal_on_slot_click(slot_index, button, action_type, player);
    }

    /// Internal slot click handling implementation.
    ///
    /// Handles all click types: pickup, quick move, swap, throw, drag, clone.
    #[expect(clippy::too_many_lines)]
    fn internal_on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        if action_type == SlotActionType::PickupAll && button == 0 {
            let behavior = self.get_behaviour_mut();
            let mut cursor_stack = behavior
                .cursor_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut to_pick_up = cursor_stack.get_max_stack_size() - cursor_stack.item_count;

            for (index, slot) in behavior.slots.iter().enumerate() {
                if to_pick_up == 0 {
                    break;
                }

                let item_stack = slot.get_cloned_stack();
                if !item_stack.are_items_and_components_equal(&cursor_stack) {
                    continue;
                }

                if !behavior.can_grab_from_slot(index) || !slot.allow_modification(player) {
                    continue;
                }

                let taken_stack = if index < behavior.vehicle_slots {
                    take_vehicle_stack(slot.as_ref(), &item_stack, to_pick_up, player)
                } else {
                    slot.safe_take(
                        item_stack.item_count.min(to_pick_up),
                        cursor_stack.get_max_stack_size() - cursor_stack.item_count,
                        player,
                    )
                };
                to_pick_up -= taken_stack.item_count;
                cursor_stack.increment(taken_stack.item_count);
            }
        } else if action_type == SlotActionType::QuickCraft {
            let drag_type = button & 3;
            let drag_button = (button >> 2) & 3;
            let behaviour = self.get_behaviour_mut();
            if drag_type == 0 {
                behaviour.drag_slots.clear();
            } else if drag_type == 1 {
                if slot_index < 0 {
                    warn!("Invalid slot index for drag action: {slot_index}. Must be >= 0");
                    return;
                }
                let cursor_stack = behaviour
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);

                let slot = &behaviour.slots[slot_index as usize];
                let stack = slot.get_stack();
                if behaviour.can_put_in_slot(slot_index as usize)
                    && !cursor_stack.is_empty()
                    && slot.can_insert(&cursor_stack)
                    && (stack.are_items_and_components_equal(&cursor_stack) || stack.is_empty())
                    && slot.get_max_item_count_for_stack(&cursor_stack) > stack.item_count
                {
                    behaviour.drag_slots.push(slot_index as u32);
                }
            } else if drag_type == 2 && !behaviour.drag_slots.is_empty() {
                // process drag end
                if behaviour.drag_slots.len() == 1 {
                    let slot = behaviour.drag_slots[0] as i32;
                    behaviour.drag_slots.clear();
                    self.internal_on_slot_click(slot, drag_button, SlotActionType::Pickup, player);

                    return;
                }
                if drag_button == 2 && !player.has_infinite_materials() {
                    return; // Only creative
                }

                let mut cursor_stack = behaviour
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let initial_count = cursor_stack.item_count;
                let slots_count = behaviour.drag_slots.len();
                for slot_index in &behaviour.drag_slots {
                    let Some(slot) = behaviour.slots.get(*slot_index as usize).cloned() else {
                        continue;
                    };
                    let stack = slot.get_stack();

                    if behaviour.can_put_in_slot(*slot_index as usize)
                        && (stack.are_items_and_components_equal(&cursor_stack) || stack.is_empty())
                        && slot.can_insert(&cursor_stack)
                    {
                        let mut inserting_count = match drag_button {
                            0 => (initial_count as usize)
                                .checked_div(slots_count)
                                .map_or(0, |c| c as u8),
                            1 => 1,
                            2 => {
                                cursor_stack.item_count = cursor_stack.get_max_stack_size();
                                cursor_stack.item_count
                            }
                            _ => 0,
                        };
                        inserting_count = inserting_count
                            .min(
                                slot.get_max_item_count_for_stack(&cursor_stack)
                                    .saturating_sub(stack.item_count),
                            )
                            .min(cursor_stack.item_count);
                        if inserting_count > 0 {
                            let mut new_stack = stack.clone();
                            if new_stack.is_empty() {
                                new_stack = cursor_stack.copy_with_count(0);
                            }
                            new_stack.increment(inserting_count);
                            if (*slot_index as usize) < behaviour.vehicle_slots {
                                if !replace_vehicle_stack(slot.as_ref(), &stack, &new_stack) {
                                    continue;
                                }
                            } else {
                                slot.set_stack(new_stack);
                            }
                            if drag_button != 2 {
                                cursor_stack.decrement(inserting_count);
                            }
                            if cursor_stack.is_empty() {
                                *cursor_stack = ItemStack::EMPTY.clone();
                                break;
                            }
                        }
                    }
                }

                if drag_button == 2 {
                    *cursor_stack = ItemStack::EMPTY.clone();
                }
                behaviour.drag_slots.clear();
            }
        } else if action_type == SlotActionType::Throw {
            if slot_index >= 0
                && self.get_behaviour().can_grab_from_slot(slot_index as usize)
                && self
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            {
                let slot = self.get_behaviour().slots[slot_index as usize].clone();
                let prev_stack = slot.get_cloned_stack();
                if !prev_stack.is_empty() {
                    if (slot_index as usize) < self.get_behaviour().vehicle_slots {
                        let amount = if button == 1 {
                            prev_stack.item_count
                        } else {
                            1
                        };
                        let dropped =
                            take_vehicle_stack(slot.as_ref(), &prev_stack, amount, player);
                        if !dropped.is_empty() {
                            self.get_behaviour_mut().drop_item(player, dropped, true);
                        }
                        return;
                    }
                    if button == 1 {
                        // Throw all
                        while slot
                            .get_cloned_stack()
                            .are_items_and_components_equal(&prev_stack)
                        {
                            let drop_stack = slot.safe_take(prev_stack.item_count, u8::MAX, player);
                            if drop_stack.is_empty() {
                                break;
                            }
                            slot.on_take_item(player, &drop_stack);
                            self.get_behaviour_mut().drop_item(player, drop_stack, true);
                        }
                    } else {
                        let drop_stack = slot.safe_take(1, u8::MAX, player);
                        if !drop_stack.is_empty() {
                            slot.on_take_item(player, &drop_stack);
                            self.get_behaviour_mut().drop_item(player, drop_stack, true);
                        }
                    }
                    if !self.get_behaviour().defers_equipment && self.window_type().is_none() {
                        let remaining = slot.get_cloned_stack();
                        if let Some(slot) = player_screen_equipment_slot(slot_index as usize)
                            && (remaining.uid != prev_stack.uid
                                || !remaining.are_equal(&prev_stack))
                        {
                            player.enqueue_equipment_transition(&slot, &prev_stack, &remaining);
                        }
                    }
                }
            }
        } else if action_type == SlotActionType::Clone {
            if player.has_infinite_materials() && slot_index >= 0 {
                let behaviour = self.get_behaviour_mut();
                let mut cursor_stack = behaviour
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !cursor_stack.is_empty() {
                    return;
                }
                let slot = behaviour.slots[slot_index as usize].clone();
                let stack = slot.get_stack();
                *cursor_stack = stack.copy_with_count(stack.get_max_stack_size());
            }
        } else if (action_type == SlotActionType::Pickup
            || action_type == SlotActionType::QuickMove)
            && (button == 0 || button == 1)
        {
            let click_type = if button == 0 {
                MouseClick::Left
            } else {
                MouseClick::Right
            };

            // Drop item if outside inventory
            if slot_index == SLOT_INDEX_OUTSIDE {
                let mut cursor_stack = self
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let dropped = if click_type == MouseClick::Left {
                    std::mem::replace(&mut *cursor_stack, ItemStack::EMPTY.clone())
                } else {
                    cursor_stack.split(1)
                };
                drop(cursor_stack);
                if !dropped.is_empty() {
                    self.get_behaviour_mut().drop_item(player, dropped, true);
                }
            } else if action_type == SlotActionType::QuickMove {
                if slot_index < 0 {
                    return;
                }

                let slot = self.get_behaviour().slots[slot_index as usize].clone();

                if !self.get_behaviour().can_grab_from_slot(slot_index as usize)
                    || !slot.can_take_items(player)
                {
                    return;
                }

                let mut moved_stack = self.quick_move(player, slot_index);

                while !moved_stack.is_empty()
                    && ItemStack::are_items_and_components_equal(
                        &slot.get_cloned_stack(),
                        &moved_stack,
                    )
                {
                    moved_stack = self.quick_move(player, slot_index);
                }
            } else {
                // Pickup
                if slot_index < 0 {
                    return;
                }

                let slot = self.get_behaviour().slots[slot_index as usize].clone();

                if click_type == MouseClick::Left {
                    slot.on_click(player);
                }

                let slot_stack = slot.get_cloned_stack();
                let can_put = self.get_behaviour().can_put_in_slot(slot_index as usize);
                let can_grab = self.get_behaviour().can_grab_from_slot(slot_index as usize);
                let mut cursor_stack = self
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);

                let vehicle_slot = (slot_index as usize) < self.get_behaviour().vehicle_slots;
                let insert = |stack: ItemStack, count| {
                    if vehicle_slot {
                        insert_vehicle_stack(slot.as_ref(), &slot_stack, stack, count)
                    } else {
                        slot.insert_stack_count(stack, count)
                    }
                };
                // 26.3 Bundle click overrides (`AbstractContainerMenu.tryItemClickBehaviourOverride`):
                // 1. `BundleItem.overrideStackedOnOther` (bundle on cursor)
                if cursor_stack
                    .get_data_component::<BundleContentsImpl>()
                    .is_some()
                {
                    if click_type == MouseClick::Left && !slot_stack.is_empty() {
                        if can_grab
                            && slot.can_take_items(player)
                            && BundleContentsImpl::can_item_be_in_bundle(&slot_stack)
                        {
                            let max_to_add = cursor_stack
                                .get_data_component::<BundleContentsImpl>()
                                .map_or(0, |b| b.max_amount_to_add(&slot_stack));
                            if max_to_add > 0 {
                                let mut taken = if vehicle_slot {
                                    take_vehicle_stack(
                                        slot.as_ref(),
                                        &slot_stack,
                                        max_to_add,
                                        player,
                                    )
                                } else {
                                    slot.safe_take(slot_stack.item_count, max_to_add, player)
                                };
                                if !taken.is_empty()
                                    && let Some(bundle) =
                                        cursor_stack.get_data_component_mut::<BundleContentsImpl>()
                                {
                                    bundle.try_insert(&mut taken);
                                }
                            }
                        }
                        slot.mark_dirty();
                        return;
                    } else if click_type == MouseClick::Right && slot_stack.is_empty() {
                        if can_put
                            && let Some(bundle) =
                                cursor_stack.get_data_component_mut::<BundleContentsImpl>()
                            && let Some(extracted) = bundle.try_extract()
                        {
                            let mut remainder = if slot.can_insert(&extracted) {
                                let count = extracted.item_count;
                                insert(extracted, count)
                            } else {
                                extracted
                            };
                            if !remainder.is_empty() {
                                bundle.try_insert(&mut remainder);
                            }
                        }
                        slot.mark_dirty();
                        return;
                    }
                }

                // BundleItem.overrideOtherStackedOnMe. A vehicle slot may have
                // changed since the click, so only spend the cursor inside its commit.
                if let Some(contents) = slot_stack.get_data_component::<BundleContentsImpl>() {
                    let edit = |change: &mut dyn FnMut(&mut BundleContentsImpl) -> bool| {
                        if vehicle_slot {
                            update_vehicle_bundle(slot.as_ref(), &slot_stack, change);
                        } else {
                            let mut stack = slot.get_stack();
                            if stack
                                .get_data_component_mut::<BundleContentsImpl>()
                                .is_some_and(change)
                            {
                                slot.set_stack(stack);
                            }
                        }
                    };
                    if click_type == MouseClick::Left && !cursor_stack.is_empty() {
                        if can_put
                            && slot.allow_modification(player)
                            && slot.can_insert(&cursor_stack)
                        {
                            edit(&mut |bundle| {
                                let inserted = bundle.try_insert(&mut cursor_stack);
                                if cursor_stack.is_empty() {
                                    *cursor_stack = ItemStack::EMPTY.clone();
                                }
                                inserted
                            });
                        }
                        slot.mark_dirty();
                        return;
                    }
                    if click_type == MouseClick::Right && cursor_stack.is_empty() {
                        if can_grab && slot.allow_modification(player) {
                            edit(&mut |bundle| {
                                let Some(extracted) = bundle.try_extract() else {
                                    return false;
                                };
                                *cursor_stack = extracted;
                                true
                            });
                        }
                        slot.mark_dirty();
                        return;
                    }
                    if contents.selected_item != BundleContentsImpl::NO_SELECTED_ITEM_INDEX {
                        edit(&mut |bundle| {
                            bundle.toggle_selected_item(BundleContentsImpl::NO_SELECTED_ITEM_INDEX);
                            true
                        });
                    }
                }

                if self.handle_slot_click(
                    player,
                    click_type.clone(),
                    slot.clone(),
                    slot_stack.clone(),
                    cursor_stack.clone(),
                ) {
                    return;
                }

                if slot_stack.is_empty() {
                    if can_put && !cursor_stack.is_empty() {
                        let transfer_count = if click_type == MouseClick::Left {
                            cursor_stack.item_count
                        } else {
                            1
                        };
                        *cursor_stack = insert(cursor_stack.clone(), transfer_count);
                    }
                } else if slot.can_take_items(player) {
                    if cursor_stack.is_empty() && can_grab {
                        let take_count = if click_type == MouseClick::Left {
                            slot_stack.item_count
                        } else {
                            slot_stack.item_count.div_ceil(2)
                        };
                        if vehicle_slot {
                            *cursor_stack =
                                take_vehicle_stack(slot.as_ref(), &slot_stack, take_count, player);
                            return;
                        }
                        let taken = slot.try_take_stack_range(take_count, u8::MAX, player);
                        if let Some(taken) = taken {
                            // Reverse order of operations, shouldn't affect anything
                            *cursor_stack = taken.clone();
                            slot.on_take_item(player, &taken);
                        }
                    } else if can_put && slot.can_insert(&cursor_stack) {
                        let matching_stack =
                            ItemStack::are_items_and_components_equal(&slot_stack, &cursor_stack);
                        if !matching_stack && !can_grab {
                            return;
                        }
                        if matching_stack {
                            let insert_count = if click_type == MouseClick::Left {
                                cursor_stack.item_count
                            } else {
                                1
                            };
                            *cursor_stack = insert(cursor_stack.clone(), insert_count);
                        } else if cursor_stack.item_count
                            <= slot.get_max_item_count_for_stack(&cursor_stack)
                        {
                            let old_cursor_stack = cursor_stack.clone();
                            if (slot_index as usize) < self.get_behaviour().vehicle_slots {
                                if !replace_vehicle_stack(
                                    slot.as_ref(),
                                    &slot_stack,
                                    &old_cursor_stack,
                                ) {
                                    return;
                                }
                            } else {
                                slot.set_stack(old_cursor_stack);
                            }
                            *cursor_stack = slot_stack.clone();
                        }
                    } else if can_grab
                        && ItemStack::are_items_and_components_equal(&slot_stack, &cursor_stack)
                    {
                        if vehicle_slot {
                            let room = cursor_stack
                                .get_max_stack_size()
                                .saturating_sub(cursor_stack.item_count);
                            let taken =
                                take_vehicle_stack(slot.as_ref(), &slot_stack, room, player);
                            cursor_stack.increment(taken.item_count);
                            return;
                        }
                        let taken = slot.try_take_stack_range(
                            slot_stack.item_count,
                            cursor_stack
                                .get_max_stack_size()
                                .saturating_sub(cursor_stack.item_count),
                            player,
                        );

                        if let Some(taken) = taken {
                            cursor_stack.increment(taken.item_count);
                            slot.on_take_item(player, &taken);
                        }
                    }
                }

                if !self.get_behaviour().defers_equipment
                    && self.window_type().is_none()
                    && let Some(equipment_slot) = player_screen_equipment_slot(slot_index as usize)
                {
                    let equipped = slot.get_cloned_stack();
                    if equipped.uid != slot_stack.uid || !equipped.are_equal(&slot_stack) {
                        player.enqueue_equipment_transition(
                            &equipment_slot,
                            &slot_stack,
                            &equipped,
                        );
                    }
                }
                slot.mark_dirty();
            }
        } else if action_type == SlotActionType::Swap && ((0..9).contains(&button) || button == 40)
        {
            if slot_index < 0 {
                return;
            }
            let player_inventory = player.get_inventory();
            let mut button_stack = player_inventory.get_stack(button as usize);
            let source_slot = self.get_behaviour().slots[slot_index as usize].clone();
            let source_stack = source_slot.get_cloned_stack();
            let direct = !self.get_behaviour().defers_equipment;
            let vehicle_slot = (slot_index as usize) < self.get_behaviour().vehicle_slots;
            let source_equipment = if !vehicle_slot && direct && self.window_type().is_none() {
                if slot_index == 36 + i32::from(player_inventory.get_selected_slot()) {
                    Some(EquipmentSlot::MAIN_HAND)
                } else {
                    player_screen_equipment_slot(slot_index as usize)
                }
            } else {
                None
            };
            let button_equipment = if !direct {
                None
            } else if button == 40 {
                Some(EquipmentSlot::OFF_HAND)
            } else if i32::from(player_inventory.get_selected_slot()) == button {
                Some(EquipmentSlot::MAIN_HAND)
            } else {
                None
            };
            let button_before = button_equipment.as_ref().map(|_| button_stack.clone());
            let can_put = self.get_behaviour().can_put_in_slot(slot_index as usize);
            let can_grab = self.get_behaviour().can_grab_from_slot(slot_index as usize);

            if vehicle_slot {
                if (!source_stack.is_empty() && (!can_grab || !source_slot.can_take_items(player)))
                    || (!button_stack.is_empty()
                        && (!can_put || !source_slot.can_insert(&button_stack)))
                {
                    return;
                }
                let max = source_slot.get_max_item_count_for_stack(&button_stack);
                let mut remainder = button_stack.clone();
                let partial = button_stack.item_count > max;
                let incoming = if partial {
                    remainder.split(max)
                } else {
                    button_stack.clone()
                };
                let outgoing = if partial {
                    remainder
                } else {
                    source_stack.clone()
                };
                let changed = source_slot.get_inventory().update_stack(
                    source_slot.get_index(),
                    &mut |current| {
                        if !crate::mount_screen_handler::same_stack(current, &source_stack) {
                            return false;
                        }
                        if !player_inventory.try_replace_button(
                            button as usize,
                            &button_stack,
                            outgoing.clone(),
                        ) {
                            return false;
                        }
                        *current = incoming.clone();
                        true
                    },
                );
                if !changed {
                    return;
                }
                source_slot.mark_dirty();
                if !source_stack.is_empty() {
                    source_slot.on_take_item(player, &source_stack);
                    if partial {
                        let mut displaced = source_stack.clone();
                        player_inventory.insert_stack_anywhere(&mut displaced);
                        if !displaced.is_empty() {
                            self.get_behaviour_mut().drop_item(player, displaced, true);
                        }
                    }
                }
            } else if !button_stack.is_empty() || !source_stack.is_empty() {
                if button_stack.is_empty() {
                    if can_grab && source_slot.can_take_items(player) {
                        player_inventory.set_stack(button as usize, source_stack.clone());
                        source_slot.set_stack(ItemStack::EMPTY.clone());
                        source_slot.on_take_item(player, &source_stack);
                    }
                } else if can_put
                    && source_stack.is_empty()
                    && source_slot.can_insert(&button_stack)
                {
                    let max_count = source_slot.get_max_item_count_for_stack(&button_stack);
                    if button_stack.item_count > max_count {
                        source_slot.set_stack(button_stack.split(max_count));
                        player_inventory.set_stack(button as usize, button_stack);
                    } else {
                        player_inventory.set_stack(button as usize, ItemStack::EMPTY.clone());
                        source_slot.set_stack(button_stack);
                    }
                } else if can_grab
                    && can_put
                    && source_slot.can_take_items(player)
                    && source_slot.can_insert(&button_stack)
                {
                    let max_count = source_slot.get_max_item_count_for_stack(&button_stack);
                    if button_stack.item_count > max_count {
                        source_slot.set_stack(button_stack.split(max_count));
                        player_inventory.set_stack(button as usize, button_stack);
                        source_slot.on_take_item(player, &source_stack);

                        let mut displaced_stack = source_stack.clone();
                        player_inventory.insert_stack_anywhere(&mut displaced_stack);
                        if !displaced_stack.is_empty() {
                            self.get_behaviour_mut()
                                .drop_item(player, displaced_stack, true);
                        }
                    } else {
                        player_inventory.set_stack(button as usize, source_stack.clone());
                        source_slot.set_stack(button_stack);
                        source_slot.on_take_item(player, &source_stack);
                    }
                }
            }
            if let Some(slot) = source_equipment {
                let after = source_slot.get_cloned_stack();
                if source_stack.uid != after.uid || !source_stack.are_equal(&after) {
                    player.enqueue_equipment_transition(&slot, &source_stack, &after);
                }
            }
            if let Some((slot, before)) = button_equipment.zip(button_before) {
                let after = player_inventory.get_stack(button as usize);
                if before.uid != after.uid || !before.are_equal(&after) {
                    player.enqueue_equipment_transition(&slot, &before, &after);
                }
            }
        }
    }
}

pub trait ScreenHandlerListener: Send + Sync {
    fn on_slot_update(
        &self,
        _screen_handler: &ScreenHandlerBehaviour,
        _slot: u8,
        _stack: ItemStack,
    ) {
    }
    fn on_property_update(
        &self,
        _screen_handler: &ScreenHandlerBehaviour,
        _property: u8,
        _value: i32,
    ) {
    }
}

pub type SharedScreenHandler = Arc<Mutex<dyn ScreenHandler>>;

/// Maps a slot in the personal screen to a physical player inventory index.
#[must_use]
pub const fn player_screen_inventory_index(slot: i32) -> Option<usize> {
    match slot {
        5..=8 => Some((44 - slot) as usize),
        9..=35 => Some(slot as usize),
        36..=44 => Some((slot - 36) as usize),
        45 => Some(PlayerInventory::OFF_HAND_SLOT),
        _ => None,
    }
}

pub trait ScreenHandlerFactory: Send + Sync {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler>;
    fn get_display_name(&self) -> TextComponent;
}

pub struct ScreenHandlerBehaviour {
    /// Slots in this screen handler (includes both container and player slots).
    pub slots: Vec<Arc<dyn Slot>>,
    /// Sync ID for client-server matching (matches the window ID in protocol).
    pub sync_id: u8,
    /// Registered listeners for slot/property changes.
    pub listeners: Vec<Arc<dyn ScreenHandlerListener>>,
    /// Sync handler for sending updates to the client.
    pub sync_handler: Option<Arc<SyncHandler>>,
    /// Current tracked stacks for comparison with previous state.
    //TODO: Check if this is needed
    pub tracked_stacks: Vec<ItemStack>,
    /// The item currently held by the player's cursor (held item).
    pub cursor_stack: Arc<Mutex<ItemStack>>,
    /// Previous tracked stacks for detecting changes that need syncing.
    pub previous_tracked_stacks: Vec<TrackedStack>,
    /// Previous cursor stack for detecting cursor changes.
    pub previous_cursor_stack: TrackedStack,
    /// Revision counter for sync tracking (increments on each change).
    pub revision: AtomicU32,
    // The wire revision does not move for cursor and property updates.
    pub(crate) sync_epoch: AtomicU64,
    pub(crate) needs_full_sync: bool,
    /// Whether sync is temporarily disabled (for batch operations).
    pub disable_sync: bool,
    /// Number of leading slots belonging to a shared mount or vehicle.
    pub vehicle_slots: usize,
    pub(crate) defers_equipment: bool,
    pub(crate) deferred_effects: Arc<Mutex<DeferredScreenEffects>>,
    /// Container properties (furnace progress, enchantment levels, etc.).
    pub properties: Vec<ScreenProperty>,
    /// Tracked property values for detecting changes.
    pub tracked_property_values: Vec<i32>,
    /// The window type for this container ( determines client UI).
    pub window_type: Option<WindowType>,
    /// Slots selected during a drag operation (for multi-slot distribution).
    pub drag_slots: Vec<u32>,
    /// Whether players can grab items out of the inventory.
    pub allow_grab_items: bool,
    /// Whether players can put items into the inventory from their own.
    pub allow_put_items: bool,
    /// Number of slots that belong to the container (not the player inventory).
    pub container_slots: usize,
}

/// A callback-visible consequence of a committed screen action.
pub enum ScreenEffect {
    Drop(ItemStack, bool),
    Crafted(ItemStack),
}

impl ScreenEffect {
    pub fn publish(self, player: &dyn InventoryPlayer) {
        match self {
            Self::Drop(stack, retain) => player.drop_item(stack, retain),
            Self::Crafted(stack) => {
                player.increment_stat(
                    StatisticCategory::Crafted,
                    i32::from(stack.item.id),
                    i32::from(stack.item_count),
                );
                player.on_recipe_crafted(&stack);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct DeferredScreenEffects {
    recording: bool,
    effects: Vec<ScreenEffect>,
}

impl DeferredScreenEffects {
    pub(crate) fn publish_or_record(
        buffer: Option<&Mutex<Self>>,
        player: &dyn InventoryPlayer,
        effect: ScreenEffect,
    ) {
        if let Some(buffer) = buffer {
            let mut deferred = buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if deferred.recording {
                deferred.effects.push(effect);
                return;
            }
        }
        effect.publish(player);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickType {
    Left,
    Right,
    ShiftLeft,
    ShiftRight,
    Middle,
    Drop,
    ControlDrop,
    DoubleClick,
    NumberKey(u8),
    Unknown,
}

impl ScreenHandlerBehaviour {
    #[must_use]
    pub fn new(sync_id: u8, window_type: Option<WindowType>) -> Self {
        Self {
            slots: Vec::new(),
            sync_id,
            listeners: Vec::new(),
            sync_handler: None,
            tracked_stacks: Vec::new(),
            cursor_stack: Arc::new(Mutex::new(ItemStack::EMPTY.clone())),
            previous_tracked_stacks: Vec::new(),
            previous_cursor_stack: TrackedStack::EMPTY,
            revision: AtomicU32::new(0),
            sync_epoch: AtomicU64::new(0),
            needs_full_sync: false,
            disable_sync: false,
            vehicle_slots: 0,
            defers_equipment: false,
            deferred_effects: Arc::default(),
            properties: Vec::new(),
            tracked_property_values: Vec::new(),
            window_type,
            drag_slots: Vec::new(),
            allow_grab_items: true,
            allow_put_items: true,
            container_slots: 0,
        }
    }

    /// Starts capturing packets for an action whose caller owns the handler lock.
    pub fn defer_updates(&mut self) -> Option<Arc<SyncHandler>> {
        self.defers_equipment = true;
        self.deferred_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recording = true;
        let previous = self.sync_handler.take();
        self.sync_handler = previous
            .as_ref()
            .map(|handler| Arc::new(handler.deferred()));
        previous
    }

    pub fn finish_deferred_updates(
        &mut self,
        previous: Option<Arc<SyncHandler>>,
    ) -> Option<Arc<SyncHandler>> {
        self.defers_equipment = false;
        self.deferred_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recording = false;
        std::mem::replace(&mut self.sync_handler, previous)
    }

    /// Records a committed drop for publication after the caller releases the
    /// screen lock. Direct screen API calls retain their immediate behavior.
    pub fn drop_item(&mut self, player: &dyn InventoryPlayer, stack: ItemStack, retain: bool) {
        DeferredScreenEffects::publish_or_record(
            Some(&self.deferred_effects),
            player,
            ScreenEffect::Drop(stack, retain),
        );
    }

    #[must_use]
    pub fn take_deferred_effects(&mut self) -> Vec<ScreenEffect> {
        std::mem::take(
            &mut self
                .deferred_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .effects,
        )
    }

    pub const fn can_put_in_slot(&self, index: usize) -> bool {
        index >= self.container_slots || self.allow_put_items
    }

    pub const fn can_grab_from_slot(&self, index: usize) -> bool {
        index >= self.container_slots || self.allow_grab_items
    }

    #[must_use]
    pub fn sync_epoch(&self) -> u64 {
        self.sync_epoch.load(Ordering::Relaxed)
    }

    /// Retires captured packet batches when a client action commits a change.
    pub fn invalidate_sync(&self) {
        self.sync_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Sends the full menu state the next time content is synchronized.
    pub const fn request_full_sync(&mut self) {
        self.needs_full_sync = true;
    }

    pub fn next_revision(&self) -> u32 {
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.revision.fetch_and(32767, Ordering::Relaxed) & 32767
    }
}

fn replace_vehicle_stack(slot: &dyn Slot, expected: &ItemStack, replacement: &ItemStack) -> bool {
    let changed = slot
        .get_inventory()
        .update_stack(slot.get_index(), &mut |current| {
            if !crate::mount_screen_handler::same_stack(current, expected) {
                return false;
            }
            *current = replacement.clone();
            true
        });
    if changed {
        slot.mark_dirty();
    }
    changed
}

fn update_vehicle_bundle(
    slot: &dyn Slot,
    expected: &ItemStack,
    mut change: impl FnMut(&mut BundleContentsImpl) -> bool,
) {
    if slot
        .get_inventory()
        .update_stack(slot.get_index(), &mut |current| {
            if !crate::mount_screen_handler::same_stack(current, expected) {
                return false;
            }
            let mut next = current.clone();
            if !next
                .get_data_component_mut::<BundleContentsImpl>()
                .is_some_and(&mut change)
            {
                return false;
            }
            *current = next;
            true
        })
    {
        slot.mark_dirty();
    }
}

fn take_vehicle_stack(
    slot: &dyn Slot,
    expected: &ItemStack,
    count: u8,
    player: &dyn InventoryPlayer,
) -> ItemStack {
    if count > 0 && !expected.is_empty() && slot.can_take_items(player) {
        // Bundle equality ignores the selected entry. Split the live stack
        // so the cursor observes selection changes made by this same click.
        let mut taken = ItemStack::EMPTY.clone();
        if slot
            .get_inventory()
            .update_stack(slot.get_index(), &mut |current| {
                if !crate::mount_screen_handler::same_stack(current, expected) {
                    return false;
                }
                taken = current.split(count);
                if current.is_empty() {
                    *current = ItemStack::EMPTY.clone();
                }
                true
            })
        {
            slot.on_take_item(player, &taken);
            return taken;
        }
    }
    ItemStack::EMPTY.clone()
}

fn insert_vehicle_stack(
    slot: &dyn Slot,
    expected: &ItemStack,
    mut stack: ItemStack,
    count: u8,
) -> ItemStack {
    if !slot.can_insert(&stack)
        || (!expected.is_empty() && !expected.are_items_and_components_equal(&stack))
    {
        return stack;
    }
    let amount = count.min(stack.item_count).min(
        slot.get_max_item_count_for_stack(&stack)
            .saturating_sub(expected.item_count),
    );
    if amount > 0 {
        let updated = if expected.is_empty() {
            stack.copy_with_count(amount)
        } else {
            let mut merged = expected.clone();
            merged.increment(amount);
            merged
        };
        if replace_vehicle_stack(slot, expected, &updated) {
            stack.decrement(amount);
            if stack.is_empty() {
                return ItemStack::EMPTY.clone();
            }
        }
    }
    stack
}
