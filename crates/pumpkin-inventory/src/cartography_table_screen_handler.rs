use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};

use crate::player::player_inventory::PlayerInventory;
use crate::screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour};
use crate::slot::Slot;

use crate::inventory::Inventory;
use crate::inventory::SimpleInventory;
use pumpkin_data::data_component_impl::{MapIdImpl, MapPostProcessingImpl};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_protocol::java::server::play::SlotActionType;

#[must_use]
pub fn is_map_item(stack: &ItemStack) -> bool {
    stack.get_data_component::<MapIdImpl>().is_some() || stack.item.id == Item::FILLED_MAP.id
}

#[must_use]
pub const fn is_additional_item(stack: &ItemStack) -> bool {
    stack.item.id == Item::PAPER.id
        || stack.item.id == Item::MAP.id
        || stack.item.id == Item::GLASS_PANE.id
}

pub struct CartographyTableScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
}

impl CartographyTableScreenHandler {
    pub const MAP_SLOT: usize = 0;
    pub const ADDITIONAL_SLOT: usize = 1;
    pub const RESULT_SLOT: usize = 2;
    pub const INV_SLOT_START: usize = 3;
    pub const INV_SLOT_END: usize = 30;
    pub const USE_ROW_SLOT_START: usize = 30;
    pub const USE_ROW_SLOT_END: usize = 39;

    pub fn new(sync_id: u8, player_inventory: &Arc<PlayerInventory>) -> Self {
        let behaviour = ScreenHandlerBehaviour::new(sync_id, Some(WindowType::CartographyTable));
        let input_inventory = Arc::new(SimpleInventory::new(2));
        let output_inventory = Arc::new(SimpleInventory::new(1));

        let mut handler = Self {
            behaviour,
            input_inventory: input_inventory.clone(),
            output_inventory: output_inventory.clone(),
        };

        handler.add_slot(Arc::new(CartographyMapSlot::new(
            input_inventory.clone() as Arc<dyn Inventory>,
            0,
        )));
        handler.add_slot(Arc::new(CartographyAdditionalSlot::new(
            input_inventory.clone() as Arc<dyn Inventory>,
            1,
        )));
        handler.add_slot(Arc::new(CartographyResultSlot::new(
            output_inventory as Arc<dyn Inventory>,
            input_inventory as Arc<dyn Inventory>,
            0,
        )));

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);

        handler
    }

    pub fn slots_changed(&mut self) {
        self.slots_changed_with_player(None);
    }

    pub fn slots_changed_with_player(&mut self, player: Option<&dyn InventoryPlayer>) {
        let map_stack = self.input_inventory.get_stack(0);
        let additional_stack = self.input_inventory.get_stack(1);
        let result_stack = self.output_inventory.get_stack(0);

        if result_stack.is_empty() || (!map_stack.is_empty() && !additional_stack.is_empty()) {
            if !map_stack.is_empty() && !additional_stack.is_empty() {
                self.setup_result_slot_with_player(player);
            }
        } else {
            self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        }
    }

    pub fn setup_result_slot(&mut self) {
        self.setup_result_slot_with_player(None);
    }

    pub fn setup_result_slot_with_player(&mut self, player: Option<&dyn InventoryPlayer>) {
        let map_stack = self.input_inventory.get_stack(0);
        let additional_stack = self.input_inventory.get_stack(1);

        if !map_stack.is_empty() && !additional_stack.is_empty() && is_map_item(&map_stack) {
            let (locked, scale) = map_stack
                .get_data_component::<MapIdImpl>()
                .and_then(|id| player.and_then(|p| p.map_state(id.id)))
                .unwrap_or((false, 0));

            let result = if additional_stack.item.id == Item::PAPER.id
                && map_stack
                    .item
                    .has_tag(&tag::Item::MINECRAFT_EXTENDABLE_MAPS)
                && !locked
                && scale < 4
            {
                let mut out = map_stack.copy_with_count(1);
                out.set_data_component(MapPostProcessingImpl::SCALE);
                out
            } else if additional_stack.item.id == Item::GLASS_PANE.id && !locked {
                let mut out = map_stack.copy_with_count(1);
                out.set_data_component(MapPostProcessingImpl::LOCK);
                out
            } else if additional_stack.item.id == Item::MAP.id {
                map_stack.copy_with_count(2)
            } else {
                self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
                return;
            };

            let current_result = self.output_inventory.get_stack(0);
            if !current_result.are_items_and_components_equal(&result) {
                self.output_inventory.set_stack(0, result);
            }
        } else {
            self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        }
    }
}

impl ScreenHandler for CartographyTableScreenHandler {
    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        self.internal_on_slot_click(slot_index, button, action_type, player);
        if slot_index == Self::RESULT_SLOT as i32 {
            let mut cursor = self
                .behaviour
                .cursor_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !cursor.is_empty() {
                player.on_crafted_post_process(&mut cursor);
            }
        }
        self.slots_changed_with_player(Some(player));
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let Some(slot) = self.get_behaviour().slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        if !slot.has_stack() {
            return ItemStack::EMPTY.clone();
        }

        let mut stack = slot.get_cloned_stack();
        let clicked = stack.clone();
        if slot_index == 2 {
            player.on_crafted_post_process(&mut stack);
            if !self.insert_item(&mut stack, 3, 39, true) {
                return ItemStack::EMPTY.clone();
            }
            slot.on_quick_move_crafted(stack.clone(), clicked.clone());
        } else if slot_index != 1 && slot_index != 0 {
            if is_map_item(&stack) {
                if !self.insert_item(&mut stack, 0, 1, false) {
                    return ItemStack::EMPTY.clone();
                }
            } else if !is_additional_item(&stack) {
                if (3..30).contains(&slot_index) {
                    if !self.insert_item(&mut stack, 30, 39, false) {
                        return ItemStack::EMPTY.clone();
                    }
                } else if (30..39).contains(&slot_index)
                    && !self.insert_item(&mut stack, 3, 30, false)
                {
                    return ItemStack::EMPTY.clone();
                }
            } else if !self.insert_item(&mut stack, 1, 2, false) {
                return ItemStack::EMPTY.clone();
            }
        } else if !self.insert_item(&mut stack, 3, 39, false) {
            return ItemStack::EMPTY.clone();
        }

        slot.set_stack(if stack.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            stack.clone()
        });
        slot.mark_dirty();
        self.slots_changed_with_player(Some(player));

        if stack.item_count == clicked.item_count {
            return ItemStack::EMPTY.clone();
        }

        slot.on_take_item(player, &stack);
        self.slots_changed_with_player(Some(player));

        clicked
    }

    fn on_closed(&mut self, _player: &dyn InventoryPlayer) -> Vec<ItemStack> {
        self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.take_close_items(self.input_inventory.as_ref(), self.input_inventory.size())
    }
}

pub struct CartographyMapSlot {
    inventory: Arc<dyn Inventory>,
    index: usize,
    id: AtomicU8,
}

impl CartographyMapSlot {
    pub fn new(inventory: Arc<dyn Inventory>, index: usize) -> Self {
        Self {
            inventory,
            index,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for CartographyMapSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn can_insert(&self, stack: &ItemStack) -> bool {
        is_map_item(stack)
    }

    fn get_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn get_cloned_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn has_stack(&self) -> bool {
        !self.inventory.get_stack(self.index).is_empty()
    }

    fn set_stack(&self, stack: ItemStack) {
        self.inventory.set_stack(self.index, stack);
    }

    fn set_stack_prev(&self, _stack: ItemStack, _previous_stack: ItemStack) {}

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

pub struct CartographyAdditionalSlot {
    inventory: Arc<dyn Inventory>,
    index: usize,
    id: AtomicU8,
}

impl CartographyAdditionalSlot {
    pub fn new(inventory: Arc<dyn Inventory>, index: usize) -> Self {
        Self {
            inventory,
            index,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for CartographyAdditionalSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn can_insert(&self, stack: &ItemStack) -> bool {
        is_additional_item(stack)
    }

    fn get_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn get_cloned_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn has_stack(&self) -> bool {
        !self.inventory.get_stack(self.index).is_empty()
    }

    fn set_stack(&self, stack: ItemStack) {
        self.inventory.set_stack(self.index, stack);
    }

    fn set_stack_prev(&self, _stack: ItemStack, _previous_stack: ItemStack) {}

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

pub struct CartographyResultSlot {
    inventory: Arc<dyn Inventory>,
    input_inventory: Arc<dyn Inventory>,
    last_sound_time: AtomicI64,
    index: usize,
    id: AtomicU8,
}

impl CartographyResultSlot {
    pub fn new(
        inventory: Arc<dyn Inventory>,
        input_inventory: Arc<dyn Inventory>,
        index: usize,
    ) -> Self {
        Self {
            inventory,
            input_inventory,
            last_sound_time: AtomicI64::new(0),
            index,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for CartographyResultSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn can_insert(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn on_take_item(&self, player: &dyn InventoryPlayer, stack: &ItemStack) {
        self.input_inventory.remove_stack_specific(0, 1);
        self.input_inventory.remove_stack_specific(1, 1);
        player.increment_stat(
            StatisticCategory::Crafted,
            stack.item.id as i32,
            stack.item_count as i32,
        );
        let game_time = player.game_time();
        if self.last_sound_time.swap(game_time, Ordering::Relaxed) != game_time {
            player.play_block_sound(Sound::UiCartographyTableTakeResult, 1.0);
        }
        self.mark_dirty();
    }

    fn get_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn get_cloned_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn has_stack(&self) -> bool {
        !self.inventory.get_stack(self.index).is_empty()
    }

    fn set_stack(&self, stack: ItemStack) {
        self.inventory.set_stack(self.index, stack);
    }

    fn set_stack_prev(&self, _stack: ItemStack, _previous_stack: ItemStack) {}

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}
