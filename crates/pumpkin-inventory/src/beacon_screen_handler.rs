use std::{any::Any, sync::Arc};

use pumpkin_data::{
    item_stack::ItemStack,
    screen::WindowType,
    tag::{self, Taggable},
};

use crate::{
    Inventory, SimpleInventory,
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenProperty},
    slot::{NormalSlot, Slot},
    window_property::PropertyDelegate,
};

pub trait BeaconAccess: PropertyDelegate {
    fn still_valid(&self, player: &dyn InventoryPlayer) -> bool;
    fn select_effects(
        &self,
        player: &dyn InventoryPlayer,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> bool;
    fn drop_payment(&self, player: &dyn InventoryPlayer, stack: ItemStack);
}

struct PaymentSlot(NormalSlot);

impl Slot for PaymentSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.0.get_inventory()
    }

    fn get_index(&self) -> usize {
        self.0.get_index()
    }

    fn set_id(&self, index: usize) {
        self.0.set_id(index);
    }

    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }

    fn can_insert(&self, stack: &ItemStack) -> bool {
        stack
            .item
            .has_tag(&tag::Item::MINECRAFT_BEACON_PAYMENT_ITEMS)
    }

    fn get_max_item_count(&self) -> u8 {
        1
    }
}

pub struct BeaconScreenHandler {
    beacon: Arc<dyn BeaconAccess>,
    behaviour: ScreenHandlerBehaviour,
}

pub fn create_beacon_handler(
    sync_id: u8,
    player_inventory: &Arc<PlayerInventory>,
    beacon: Arc<dyn BeaconAccess>,
) -> BeaconScreenHandler {
    struct BeaconScreenListener;
    impl crate::screen_handler::ScreenHandlerListener for BeaconScreenListener {
        fn on_property_update(&self, screen: &ScreenHandlerBehaviour, index: u8, value: i32) {
            if let Some(sync) = &screen.sync_handler {
                sync.update_property(screen, i32::from(index), value);
            }
        }
    }

    let mut handler = BeaconScreenHandler {
        beacon,
        behaviour: ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Beacon)),
    };
    handler.add_slot(Arc::new(PaymentSlot(NormalSlot::new(
        Arc::new(SimpleInventory::new(1)),
        0,
    ))));
    for index in 0..handler.beacon.get_properties_size() {
        handler.add_property(ScreenProperty::new(handler.beacon.clone(), index as u8));
    }
    handler.add_listener(Arc::new(BeaconScreenListener));
    let inventory: Arc<dyn Inventory> = player_inventory.clone();
    handler.add_player_slots(&inventory);
    handler
}

impl BeaconScreenHandler {
    pub fn update_effects(
        &mut self,
        player: &dyn InventoryPlayer,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> bool {
        let slot = &self.behaviour.slots[0];
        let payment = slot.get_stack();
        if payment.item_count != 1
            || !slot.can_insert(&payment)
            || !self.beacon.select_effects(player, primary, secondary)
        {
            return false;
        }
        slot.take_stack(1);
        self.send_content_updates();
        true
    }
}

impl ScreenHandler for BeaconScreenHandler {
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

    fn can_use(&self, player: &dyn InventoryPlayer) -> bool {
        self.beacon.still_valid(player)
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        let stack = self.behaviour.slots[0].get_inventory().remove_stack(0);
        if !stack.is_empty() {
            self.beacon.drop_payment(player, stack);
        }
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        const HOTBAR: i32 = 28;
        const END: i32 = 37;
        let Some(slot) = self.behaviour.slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        let mut stack = slot.get_stack();
        let original = stack.clone();
        let payment = &self.behaviour.slots[0];
        let (start, end, reverse) = if slot_index == 0 {
            (1, END, true)
        } else if !payment.has_stack() && payment.can_insert(&stack) && stack.item_count == 1 {
            (0, 1, false)
        } else if slot_index < HOTBAR {
            (HOTBAR, END, false)
        } else {
            (1, HOTBAR, false)
        };
        if stack.is_empty() || !self.insert_item(&mut stack, start, end, reverse) {
            return ItemStack::EMPTY.clone();
        }
        slot.set_stack(stack.clone());
        slot.on_take_item(player, &stack);
        original
    }
}
