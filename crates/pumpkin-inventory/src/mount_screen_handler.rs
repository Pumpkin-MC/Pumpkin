use std::any::Any;
use std::sync::Arc;

use crate::inventory::Inventory;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item_stack::ItemStack;

use crate::player::player_inventory::PlayerInventory;
use crate::screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour};
use crate::slot::{ArmorSlot, NormalSlot};

pub type MountValidityCheck = Box<dyn Fn(&dyn InventoryPlayer) -> bool + Send + Sync>;

pub struct MountScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    pub validity_check: Option<MountValidityCheck>,
    /// The slot Bedrock shows as its single mount equipment slot.
    pub bedrock_equip_slot: Option<usize>,
    pub mount_inventory: Arc<dyn Inventory>,
    pub saddle_inventory: Arc<dyn Inventory>,
    pub armor_inventory: Arc<dyn Inventory>,
    pub inventory_columns: usize,
}

impl MountScreenHandler {
    pub const SLOT_SADDLE: usize = 0;
    pub const SLOT_BODY_ARMOR: usize = 1;
    pub const SLOT_INVENTORY_START: usize = 2;
    pub const INVENTORY_ROWS: usize = 3;

    #[must_use]
    pub const fn get_inventory_size(inventory_columns: usize) -> usize {
        inventory_columns * Self::INVENTORY_ROWS
    }

    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        mount_inventory: Arc<dyn Inventory>,
        saddle_inventory: Arc<dyn Inventory>,
        armor_inventory: Arc<dyn Inventory>,
        inventory_columns: usize,
    ) -> Self {
        let mut handler = Self {
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
            validity_check: None,
            bedrock_equip_slot: None,
            mount_inventory,
            saddle_inventory: saddle_inventory.clone(),
            armor_inventory: armor_inventory.clone(),
            inventory_columns,
        };

        handler.behaviour.vehicle_slots =
            Self::SLOT_INVENTORY_START + handler.mount_inventory.size();
        handler.add_slot(Arc::new(ArmorSlot::new(
            saddle_inventory,
            0,
            EquipmentSlot::SADDLE,
        )));
        handler.add_slot(Arc::new(ArmorSlot::new(
            armor_inventory,
            0,
            EquipmentSlot::BODY,
        )));

        let mount_size = handler.mount_inventory.size();
        for i in 0..mount_size {
            handler.add_slot(Arc::new(NormalSlot::new(
                handler.mount_inventory.clone(),
                i,
            )));
        }

        let pi: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&pi);

        handler
    }
}

impl ScreenHandlerBehaviour {
    #[must_use]
    pub const fn vehicle_slot_count(&self) -> usize {
        self.vehicle_slots
    }

    /// The vehicle owns the commit. Validate both snapshots before changing either
    /// side. Never wait for a player lock under a vehicle or equipment guard.
    /// The second endpoint is a screen slot, or the cursor when absent.
    #[must_use]
    #[expect(clippy::too_many_arguments)]
    pub fn commit_vehicle_exchange(
        &self,
        player: &PlayerInventory,
        index: usize,
        before: &ItemStack,
        after: &ItemStack,
        other: Option<usize>,
        other_before: &ItemStack,
        other_after: &ItemStack,
    ) -> bool {
        if index >= self.vehicle_slots || other == Some(index) {
            return false;
        }
        let slot = &self.slots[index];
        let inventory = slot.get_inventory();
        let exchange = |a: &mut ItemStack, b: &mut ItemStack| {
            if !same_stack(a, before) || !same_stack(b, other_before) {
                return false;
            }
            *a = after.clone();
            *b = other_after.clone();
            true
        };
        let changed = match other {
            None => inventory.update_stack(slot.get_index(), &mut |current| {
                self.cursor_stack
                    .try_lock()
                    .is_ok_and(|mut cursor| exchange(current, &mut cursor))
            }),
            Some(i) if i < self.vehicle_slots => {
                let second = &self.slots[i];
                let target = second.get_inventory();
                if Arc::ptr_eq(&inventory, &target) {
                    inventory.update_pair(slot.get_index(), second.get_index(), &mut { exchange })
                } else if index < MountScreenHandler::SLOT_INVENTORY_START
                    && i < MountScreenHandler::SLOT_INVENTORY_START
                {
                    // Both equipment views share one lock. Bedrock exposes just one.
                    false
                } else if i < MountScreenHandler::SLOT_INVENTORY_START {
                    // Equipment notifications must run outside the cargo lock.
                    target.update_stack(second.get_index(), &mut |b| {
                        inventory.update_stack(slot.get_index(), &mut |a| exchange(a, b))
                    })
                } else {
                    inventory.update_stack(slot.get_index(), &mut |a| {
                        target.update_stack(second.get_index(), &mut |b| exchange(a, b))
                    })
                }
            }
            Some(i) => {
                let Some(second) = self.slots.get(i) else {
                    return false;
                };
                inventory.update_stack(slot.get_index(), &mut |a| {
                    player
                        .main_inventory
                        .try_write()
                        .is_ok_and(|mut main| exchange(a, &mut main[second.get_index()]))
                })
            }
        };
        if changed {
            slot.mark_dirty();
            if let Some(i) = other {
                self.slots[i].mark_dirty();
            }
        }
        changed
    }

    /// Move into matching stacks first, then the first vacant slot. Validate
    /// each partial transfer separately so a racing viewer cannot lose its share.
    pub(crate) fn quick_move_vehicle(
        &self,
        player: &dyn InventoryPlayer,
        index: usize,
        cargo_start: usize,
    ) -> Option<ItemStack> {
        let source = self.slots.get(index)?;
        let original = source.get_stack();
        if original.is_empty() || !self.can_grab_from_slot(index) || !source.can_take_items(player)
        {
            return Some(ItemStack::EMPTY.clone());
        }
        let withdraw = index < self.vehicle_slots;
        let mut remaining = original.clone();
        let inventory = player.get_inventory();
        let mut transfer = |dest: usize, empty: bool| {
            let slot = &self.slots[dest];
            let before = slot.get_stack();
            if before.is_empty() != empty
                || !self.can_put_in_slot(dest)
                || !slot.can_insert(&remaining)
                || (!empty && !before.are_items_and_components_equal(&remaining))
            {
                return false;
            }
            let count = slot
                .get_max_item_count_for_stack(&remaining)
                .saturating_sub(before.item_count)
                .min(remaining.item_count);
            if count == 0 {
                return false;
            }
            let mut rest = remaining.clone();
            let mut added = rest.split(count);
            if !empty {
                added = before.clone();
                added.increment(count);
            }
            if rest.is_empty() {
                rest = ItemStack::EMPTY.clone();
            }
            let committed = if withdraw {
                self.commit_vehicle_exchange(
                    &inventory,
                    index,
                    &remaining,
                    &rest,
                    Some(dest),
                    &before,
                    &added,
                )
            } else {
                self.commit_vehicle_exchange(
                    &inventory,
                    dest,
                    &before,
                    &added,
                    Some(index),
                    &remaining,
                    &rest,
                )
            };
            if !committed {
                return true;
            }
            remaining = rest;
            empty || remaining.is_empty()
        };
        let mut done = !withdraw && (0..cargo_start).rev().any(|i| transfer(i, true));
        for empty in [false, true] {
            if done {
                break;
            }
            done = if withdraw {
                (self.vehicle_slots..self.slots.len())
                    .rev()
                    .any(|i| transfer(i, empty))
            } else {
                (cargo_start..self.vehicle_slots).any(|i| transfer(i, empty))
            };
        }
        if remaining.item_count == original.item_count {
            return (done || withdraw).then(|| ItemStack::EMPTY.clone());
        }
        // ChestMenu and AbstractMountInventoryMenu mark both slots changed
        // during the move without invoking the normal pickup callback.
        Some(original)
    }
}

pub(crate) fn same_stack(current: &ItemStack, expected: &ItemStack) -> bool {
    current.are_equal(expected) && (expected.is_empty() || current.uid == expected.uid)
}

impl ScreenHandler for MountScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn can_use(&self, player: &dyn InventoryPlayer) -> bool {
        self.validity_check
            .as_ref()
            .is_none_or(|check| check(player))
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let Some(slot) = self.behaviour.slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        if let Some(result) = self.behaviour.quick_move_vehicle(
            player,
            slot_index as usize,
            Self::SLOT_INVENTORY_START,
        ) {
            return result;
        }
        let mut stack = slot.get_stack();
        let player_container_start = self.behaviour.vehicle_slots as i32;
        let player_container_end = player_container_start + 27;
        let player_hotbar_start = player_container_end;
        let player_hotbar_end = player_hotbar_start + 9;

        if (player_hotbar_start..player_hotbar_end).contains(&slot_index) {
            if !self.insert_item(
                &mut stack,
                player_container_start,
                player_container_end,
                false,
            ) {
                return ItemStack::EMPTY.clone();
            }
        } else if (player_container_start..player_container_end).contains(&slot_index) {
            if !self.insert_item(&mut stack, player_hotbar_start, player_hotbar_end, false) {
                return ItemStack::EMPTY.clone();
            }
        } else if !self.insert_item(&mut stack, player_hotbar_start, player_container_end, false) {
            return ItemStack::EMPTY.clone();
        }

        // Vanilla moved its live stack already; ours is a copy, so write it back.
        if stack.is_empty() {
            slot.set_stack(ItemStack::EMPTY.clone());
        } else {
            slot.set_stack(stack);
        }
        ItemStack::EMPTY.clone()
    }
}

pub struct NautilusInventoryScreenHandler {
    pub mount_handler: MountScreenHandler,
}

impl NautilusInventoryScreenHandler {
    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        nautilus_inventory: Arc<dyn Inventory>,
        saddle_inventory: Arc<dyn Inventory>,
        armor_inventory: Arc<dyn Inventory>,
        inventory_columns: usize,
    ) -> Self {
        Self {
            mount_handler: MountScreenHandler::new(
                sync_id,
                player_inventory,
                nautilus_inventory,
                saddle_inventory,
                armor_inventory,
                inventory_columns,
            ),
        }
    }
}

impl ScreenHandler for NautilusInventoryScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        self.mount_handler.get_behaviour()
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        self.mount_handler.get_behaviour_mut()
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.mount_handler.on_closed(player);
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        self.mount_handler.quick_move(player, slot_index)
    }
}
