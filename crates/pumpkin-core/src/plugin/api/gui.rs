use std::any::Any;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::entity::player::Player;
use pumpkin_data::{item_stack::ItemStack, screen::WindowType};
use pumpkin_inventory::inventory::SimpleInventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, SharedScreenHandler, SlotRule,
};
use pumpkin_inventory::slot::{NormalSlot, Slot};
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_util::text::TextComponent;

/// The plugin GUI shown by `handler`, if any.
pub(crate) fn plugin_gui_id(handler: &dyn ScreenHandler) -> Option<u64> {
    handler
        .as_any()
        .downcast_ref::<PluginScreenHandler>()
        .map(|gui| gui.gui_id)
        .filter(|&id| id != 0)
}

/// Resolve only real storage slots. A preview or a private icon has no backing menu index.
#[must_use]
pub fn slot_binding(handler: &dyn ScreenHandler, slot: &dyn Slot) -> (bool, Option<u32>) {
    let inv = slot.get_inventory();
    let player = inv.as_any().is::<PlayerInventory>();
    let index = slot.get_index();
    let backed = player
        || !handler.as_any().is::<PluginScreenHandler>()
        || inv.as_any().is::<PluginInventory>();
    (
        player,
        (backed && index < inv.size()).then_some(index as u32),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayPatchError {
    InvalidSlot,
    InteractiveSlot,
}

pub enum DisplaySlotPatch {
    Show {
        item: ItemStack,
        button: Option<u32>,
    },
    Reset,
}

pub struct PluginGui {
    pub id: u64,
    pub window_type: WindowType,
    pub title: TextComponent,
    pub inventory: Arc<PluginInventory>,
    pub allow_grab_items: bool,
    pub allow_put_items: bool,
    pub slot_rules: Vec<Option<SlotRule>>,
    pub views: Vec<(u64, Weak<Player>, Weak<()>)>,
}

impl PluginGui {
    #[must_use]
    pub fn next_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// Refundable slots belong to one player. Never share them or give away prefilled icons.
    pub fn create_view(
        &mut self,
        sync_id: u8,
        player: Weak<Player>,
        player_inventory: &Arc<PlayerInventory>,
    ) -> Option<SharedScreenHandler> {
        self.views.retain(|(_, _, view)| view.strong_count() != 0);
        for (slot, rule) in self.slot_rules.iter().enumerate() {
            if rule.is_some_and(|rule| rule.return_on_close)
                && (!self.views.is_empty() || !self.inventory.get_stack(slot).is_empty())
            {
                return None;
            }
        }
        let mut handler = PluginScreenHandler::new(
            sync_id,
            self.window_type,
            player_inventory,
            &self.inventory,
            self.allow_grab_items,
            self.allow_put_items,
        );
        handler.gui_id = self.id;
        handler.base_slot_rules.clone_from(&self.slot_rules);
        handler.behaviour.slot_rules.clone_from(&self.slot_rules);
        let id = handler.behaviour.view_id;
        let lifetime = Arc::new(());
        self.views.push((id, player, Arc::downgrade(&lifetime)));
        handler.lifetime = Some(lifetime);
        Some(Arc::new(Mutex::new(handler)))
    }

    /// Returns the number of plugin-owned slots in the screen.
    #[must_use]
    pub const fn inventory_size(window_type: WindowType) -> usize {
        match window_type {
            WindowType::Generic9x1 | WindowType::Generic3x3 | WindowType::Crafter3x3 => 9,
            WindowType::Generic9x2 => 18,
            WindowType::Generic9x3 | WindowType::ShulkerBox | WindowType::Jukebox => 27,
            WindowType::Generic9x4 => 36,
            WindowType::Generic9x5 => 45,
            WindowType::Generic9x6 => 54,
            WindowType::Anvil
            | WindowType::BlastFurnace
            | WindowType::Furnace
            | WindowType::Grindstone
            | WindowType::Merchant
            | WindowType::Smoker
            | WindowType::CartographyTable => 3,
            WindowType::Beacon | WindowType::Lectern => 1,
            WindowType::BrewingStand | WindowType::Hopper => 5,
            WindowType::Crafting => 10,
            WindowType::Enchantment | WindowType::Stonecutter => 2,
            WindowType::Loom | WindowType::Smithing => 4,
        }
    }
}

pub struct PluginInventory {
    pub slots: Arc<RwLock<Vec<ItemStack>>>,
    // Slot operations can span several reads and writes across independent handlers.
    pub interaction: Arc<Mutex<()>>,
    view: Option<Weak<()>>,
}

impl PluginInventory {
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.view
            .as_ref()
            .is_none_or(|view| view.strong_count() != 0)
    }

    #[must_use]
    pub fn new(size: usize) -> Self {
        Self {
            slots: Arc::new(RwLock::new(vec![ItemStack::EMPTY.clone(); size])),
            interaction: Arc::default(),
            view: None,
        }
    }
}

impl Clearable for PluginInventory {
    fn clear(&self) {
        let mut slots = self
            .slots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_live() {
            slots.fill_with(|| ItemStack::EMPTY.clone());
        }
    }
}

impl Inventory for PluginInventory {
    fn size(&self) -> usize {
        if !self.is_live() {
            return 0;
        }
        self.slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn is_empty(&self) -> bool {
        let slots = self
            .slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !self.is_live() || slots.iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        let slots = self
            .slots
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.is_live() {
            return ItemStack::EMPTY.clone();
        }
        slots
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        let mut slots = self
            .slots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_live() && slot < slots.len() {
            std::mem::replace(&mut slots[slot], ItemStack::EMPTY.clone())
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        let mut slots = self
            .slots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_live() && slot < slots.len() && !slots[slot].is_empty() && amount > 0 {
            slots[slot].split(amount)
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        let mut slots = self
            .slots
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_live() && slot < slots.len() {
            slots[slot] = stack;
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        pumpkin_inventory::update_locked_stack(self.slots.as_ref(), slot, &mut |stack| {
            self.is_live() && update(stack)
        })
    }

    fn on_open(&self) {}

    fn on_close(&self) {}

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub struct PluginScreenHandler {
    pub gui_id: u64,
    pub inventory: Arc<PluginInventory>,
    behaviour: ScreenHandlerBehaviour,
    base_slot_rules: Vec<Option<SlotRule>>,
    // A callback may retain the handler after the menu has closed.
    lifetime: Option<Arc<()>>,
    display: Option<Arc<SimpleInventory>>,
}

impl PluginScreenHandler {
    /// A view can expire while a plugin awaits an item or a transaction.
    #[must_use]
    pub fn view_inventory(&self) -> Option<Arc<PluginInventory>> {
        Some(Arc::new(PluginInventory {
            slots: self.inventory.slots.clone(),
            interaction: self.inventory.interaction.clone(),
            view: Some(Arc::downgrade(self.lifetime.as_ref()?)),
        }))
    }

    /// Local overrides may only replace non-interactive slots, never shared storage.
    pub fn patch_display(
        &mut self,
        patches: Vec<(usize, DisplaySlotPatch)>,
    ) -> Result<(), DisplayPatchError> {
        let b = &mut self.behaviour;
        for (index, _) in &patches {
            if *index >= b.container_slots {
                return Err(DisplayPatchError::InvalidSlot);
            }
            if b.can_put_in_slot(*index) || b.can_grab_from_slot(*index) {
                return Err(DisplayPatchError::InteractiveSlot);
            }
        }
        for (index, patch) in patches {
            match patch {
                DisplaySlotPatch::Show { item, button } => {
                    let display = self
                        .display
                        .get_or_insert_with(|| Arc::new(SimpleInventory::new(b.container_slots)));
                    display.set_stack(index, item);
                    let slot = PluginPreviewSlot(NormalSlot::new(display.clone(), index));
                    slot.set_id(index);
                    b.slots[index] = Arc::new(slot);
                    if b.slot_rules.len() <= index {
                        b.slot_rules.resize(b.container_slots, None);
                    }
                    b.slot_rules[index] = Some(SlotRule {
                        take: false,
                        put: false,
                        button,
                        return_on_close: false,
                    });
                }
                DisplaySlotPatch::Reset => {
                    if let Some(display) = &self.display {
                        display.set_stack(index, ItemStack::EMPTY.clone());
                    }
                    let slot = NormalSlot::new(self.inventory.clone(), index);
                    slot.set_id(index);
                    b.slots[index] = Arc::new(slot);
                    if index < b.slot_rules.len() {
                        b.slot_rules[index] = self.base_slot_rules.get(index).copied().flatten();
                    }
                }
            }
        }
        self.send_content_updates();
        Ok(())
    }

    #[must_use]
    pub fn new(
        sync_id: u8,
        window_type: WindowType,
        player_inventory: &Arc<PlayerInventory>,
        inventory: &Arc<PluginInventory>,
        allow_grab_items: bool,
        allow_put_items: bool,
    ) -> Self {
        let mut behaviour = ScreenHandlerBehaviour::new(sync_id, Some(window_type));
        behaviour.allow_grab_items = allow_grab_items;
        behaviour.allow_put_items = allow_put_items;
        behaviour.container_slots = inventory.size();

        let mut handler = Self {
            gui_id: 0,
            inventory: inventory.clone(),
            base_slot_rules: Vec::new(),
            lifetime: None,
            display: None,
            behaviour,
        };

        for i in 0..inventory.size() {
            handler.add_slot(Arc::new(NormalSlot::new(inventory.clone(), i)));
        }
        if window_type != WindowType::Lectern {
            let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
            handler.add_player_slots(&player_inventory);
        }
        if window_type == WindowType::Crafter3x3 {
            // CrafterMenu puts its noninteractive preview after the player inventory.
            handler.add_slot(Arc::new(PluginPreviewSlot(NormalSlot::new(
                Arc::new(SimpleInventory::new(1)),
                0,
            ))));
        }

        handler
    }
}

struct PluginPreviewSlot(NormalSlot);

impl Slot for PluginPreviewSlot {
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

    fn can_insert(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn can_take_items(&self, _player: &dyn InventoryPlayer) -> bool {
        false
    }
}

impl PluginScreenHandler {
    pub(crate) fn take_refunds(&mut self) -> Vec<ItemStack> {
        let rules = std::mem::take(&mut self.behaviour.slot_rules);
        let mut refunds = Vec::new();
        {
            let mut slots = self
                .inventory
                .slots
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.lifetime = None;
            for (item, rule) in slots.iter_mut().zip(rules) {
                if rule.is_some_and(|rule| rule.return_on_close) && !item.is_empty() {
                    refunds.push(std::mem::replace(item, ItemStack::EMPTY.clone()));
                }
            }
        }
        let mut cursor = self
            .behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cursor.is_empty() {
            refunds.push(std::mem::replace(&mut *cursor, ItemStack::EMPTY.clone()));
        }
        self.inventory.on_close();
        refunds
    }
}

impl ScreenHandler for PluginScreenHandler {
    fn on_closed(&mut self, _player: &dyn InventoryPlayer) -> Vec<ItemStack> {
        self.take_refunds()
    }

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

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let mut stack_left = ItemStack::EMPTY.clone();
        let slot = self.get_behaviour().slots[slot_index as usize].clone();

        if slot.has_stack() {
            let mut slot_stack = slot.get_stack();
            stack_left = slot_stack.clone();
            let container_slots = self.get_behaviour().container_slots as i32;

            if slot_index < container_slots {
                if !self.get_behaviour().can_grab_from_slot(slot_index as usize) {
                    return ItemStack::EMPTY.clone();
                }
                if !self.insert_item(
                    &mut slot_stack,
                    container_slots,
                    (container_slots + PlayerInventory::MAIN_SIZE as i32)
                        .min(self.get_behaviour().slots.len() as i32),
                    true,
                ) {
                    return ItemStack::EMPTY.clone();
                }
            } else if !self.insert_item(&mut slot_stack, 0, container_slots, false) {
                return ItemStack::EMPTY.clone();
            }

            if slot_stack.is_empty() {
                slot.set_stack(ItemStack::EMPTY.clone());
            } else {
                slot.set_stack(slot_stack);
            }
        }

        stack_left
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use pumpkin_data::{
        data_component_impl::{BundleContentsImpl, EquipmentSlot},
        item::Item,
        sound::Sound,
        statistic::StatisticCategory,
    };
    use pumpkin_inventory::entity_equipment::EntityEquipment;
    use pumpkin_protocol::java::{
        client::play::{
            CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
            CSetPlayerInventory, CSetSelectedSlot,
        },
        server::play::SlotActionType,
    };

    use super::*;

    struct TestPlayer(Arc<PlayerInventory>, bool);

    impl InventoryPlayer for TestPlayer {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn drop_item(&self, _item: ItemStack, _retain_ownership: bool) {}
        fn get_inventory(&self) -> Arc<PlayerInventory> {
            self.0.clone()
        }
        fn has_infinite_materials(&self) -> bool {
            self.1
        }
        fn is_creative(&self) -> bool {
            self.1
        }
        fn experience_level(&self) -> i32 {
            0
        }
        fn add_experience_levels(&self, _levels: i32) {}
        fn enchantment_seed(&self) -> i32 {
            0
        }
        fn set_enchantment_seed(&self, _seed: i32) {}
        fn enqueue_inventory_packet(
            &self,
            _packet: &CSetContainerContent,
            _window_type: Option<WindowType>,
        ) {
        }
        fn enqueue_slot_packet(
            &self,
            _packet: &CSetContainerSlot,
            _window_type: Option<WindowType>,
            _total_slots: usize,
        ) {
        }
        fn enqueue_cursor_packet(&self, _packet: &CSetCursorItem) {}
        fn enqueue_property_packet(
            &self,
            _packet: &CSetContainerProperty,
            _window_type: Option<WindowType>,
        ) {
        }
        fn enqueue_slot_set_packet(&self, _packet: &CSetPlayerInventory) {}
        fn enqueue_set_held_item_packet(&self, _packet: &CSetSelectedSlot) {}
        fn enqueue_equipment_change(&self, _slot: &EquipmentSlot, _stack: &ItemStack) {}
        fn award_experience(&self, _amount: i32) {}
        fn increment_stat(&self, _category: StatisticCategory, _stat_id: i32, _amount: i32) {}
        fn play_block_sound(&self, _sound: Sound, _pitch: f32) {}
    }

    fn handler(screen: WindowType, grab: bool, put: bool) -> (TestPlayer, PluginScreenHandler) {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(rustc_hash::FxHashMap::default()),
        ));
        let plugin_inventory = Arc::new(PluginInventory::new(PluginGui::inventory_size(screen)));
        let handler = PluginScreenHandler::new(1, screen, &inventory, &plugin_inventory, grab, put);
        (TestPlayer(inventory, false), handler)
    }

    fn set_cursor(handler: &PluginScreenHandler, stack: ItemStack) {
        *handler
            .behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
    }

    fn cursor(handler: &PluginScreenHandler) -> ItemStack {
        handler
            .behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[test]
    fn private_page_preserves_shared_slots_and_blocks_creative_clone() {
        let (mut player, mut first) = handler(WindowType::Generic9x1, false, false);
        player.1 = true;
        first.inventory.set_stack(0, ItemStack::new(1, &Item::COAL));
        let other = PluginScreenHandler::new(
            2,
            WindowType::Generic9x1,
            &player.0,
            &first.inventory,
            false,
            false,
        );
        assert!(
            first
                .patch_display(vec![(
                    0,
                    DisplaySlotPatch::Show {
                        item: ItemStack::new(1, &Item::DIAMOND),
                        button: Some(9),
                    }
                )])
                .is_ok()
        );
        assert_eq!(
            slot_binding(&first, first.behaviour.slots[0].as_ref()),
            (false, None)
        );
        assert_eq!(
            first
                .behaviour
                .slot_rules
                .first()
                .copied()
                .flatten()
                .and_then(|rule| rule.button),
            Some(9)
        );
        assert_eq!(
            slot_binding(&other, other.behaviour.slots[0].as_ref()),
            (false, Some(0))
        );
        assert_eq!(
            first.behaviour.slots[0].get_stack().item.id,
            Item::DIAMOND.id
        );
        assert_eq!(other.behaviour.slots[0].get_stack().item.id, Item::COAL.id);
        first.on_slot_click(0, 2, SlotActionType::Clone, &player);
        assert!(cursor(&first).is_empty());
        assert!(
            first
                .patch_display(vec![(0, DisplaySlotPatch::Reset)])
                .is_ok()
        );
        assert_eq!(
            slot_binding(&first, first.behaviour.slots[0].as_ref()),
            (false, Some(0))
        );
        assert_eq!(first.behaviour.slots[0].get_stack().item.id, Item::COAL.id);
        first.behaviour.allow_put_items = true;
        assert_eq!(
            first.patch_display(vec![(
                1,
                DisplaySlotPatch::Show {
                    item: ItemStack::new(1, &Item::DIAMOND),
                    button: None,
                }
            )]),
            Err(DisplayPatchError::InteractiveSlot)
        );
    }

    #[test]
    fn closed_view_cannot_modify_a_reopened_menu() {
        let (player, mut menu) = handler(WindowType::Generic9x1, true, true);
        menu.lifetime = Some(Arc::new(()));
        let old = menu.view_inventory().unwrap();
        menu.on_closed(&player);
        menu.lifetime = Some(Arc::new(()));
        let current = menu.view_inventory().unwrap();
        current.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        assert!(old.remove_stack(0).is_empty());
        old.clear();
        old.set_stack(0, ItemStack::new(2, &Item::COAL));
        assert_eq!(menu.inventory.get_stack(0).item_count, 1);
    }

    #[test]
    fn closing_returns_only_owned_input_and_output_once() {
        let (player, mut handler) = handler(WindowType::Generic9x1, false, false);
        handler.behaviour.slot_rules = vec![
            Some(SlotRule {
                take: true,
                put: true,
                button: None,
                return_on_close: true,
            }),
            Some(SlotRule {
                take: false,
                put: false,
                button: Some(7),
                return_on_close: false,
            }),
            Some(SlotRule {
                take: true,
                put: false,
                button: None,
                return_on_close: true,
            }),
        ];
        handler
            .inventory
            .set_stack(1, ItemStack::new(1, &Item::COAL));
        handler
            .inventory
            .set_stack(2, ItemStack::new(2, &Item::DIAMOND));
        player.0.set_stack(9, ItemStack::new(4, &Item::COBBLESTONE));
        handler.on_slot_click(9, 0, SlotActionType::QuickMove, &player);
        assert_eq!(handler.inventory.get_stack(0).item_count, 4);
        handler.on_slot_click(1, 0, SlotActionType::Pickup, &player);
        assert!(cursor(&handler).is_empty());
        for item in handler.on_closed(&player) {
            player.0.offer_or_drop_stack(item, &player);
        }
        assert!(handler.on_closed(&player).is_empty());
        assert_eq!(player.0.count_item(&Item::COBBLESTONE), 4);
        assert_eq!(player.0.count_item(&Item::DIAMOND), 2);
        assert_eq!(player.0.count_item(&Item::COAL), 0);
        assert_eq!(handler.inventory.get_stack(1).item_count, 1);
        assert!(handler.inventory.get_stack(0).is_empty());
        assert!(handler.inventory.get_stack(2).is_empty());
    }

    #[test]
    fn deposit_only_blocks_exchanges_but_accepts_matching_stacks() {
        let (player, mut handler) = handler(WindowType::Generic9x1, false, true);
        handler
            .inventory
            .set_stack(0, ItemStack::new(8, &Item::DIAMOND));
        for button in [0, 1] {
            set_cursor(&handler, ItemStack::new(3, &Item::COBBLESTONE));
            handler.on_slot_click(0, button, SlotActionType::Pickup, &player);
            assert_eq!(handler.inventory.get_stack(0).item.id, Item::DIAMOND.id);
            assert_eq!(handler.inventory.get_stack(0).item_count, 8);
            assert_eq!(cursor(&handler).item.id, Item::COBBLESTONE.id);
            assert_eq!(cursor(&handler).item_count, 3);
        }
        set_cursor(&handler, ItemStack::new(3, &Item::DIAMOND));
        handler.on_slot_click(0, 0, SlotActionType::Pickup, &player);
        assert_eq!(handler.inventory.get_stack(0).item_count, 11);
        assert!(cursor(&handler).is_empty());
    }

    #[test]
    fn cursor_bundle_cannot_remove_deposit_only_items() {
        let (player, mut handler) = handler(WindowType::Generic9x1, false, true);
        handler
            .inventory
            .set_stack(0, ItemStack::new(8, &Item::DIAMOND));
        let mut bundle = ItemStack::new(1, &Item::BUNDLE);
        bundle.set_data_component(BundleContentsImpl::EMPTY);
        set_cursor(&handler, bundle);
        handler.on_slot_click(0, 0, SlotActionType::Pickup, &player);
        handler.on_slot_click(0, 1, SlotActionType::Pickup, &player);
        assert_eq!(handler.inventory.get_stack(0).item_count, 8);
        assert_eq!(cursor(&handler).item.id, Item::BUNDLE.id);
        assert!(
            cursor(&handler)
                .get_data_component::<BundleContentsImpl>()
                .is_some_and(|contents| contents.items.is_empty())
        );
    }

    #[test]
    fn dragging_into_own_inventory_skips_locked_container_slots() {
        let (player, mut handler) = handler(WindowType::Generic9x1, false, false);
        set_cursor(&handler, ItemStack::new(6, &Item::COBBLESTONE));
        handler.on_slot_click(-999, 0, SlotActionType::QuickCraft, &player);
        for slot in [0, 9, 10] {
            handler.on_slot_click(slot, 1, SlotActionType::QuickCraft, &player);
        }
        handler.on_slot_click(-999, 2, SlotActionType::QuickCraft, &player);
        assert!(handler.inventory.is_empty());
        assert_eq!(player.0.get_stack(9).item_count, 3);
        assert_eq!(player.0.get_stack(10).item_count, 3);
        assert!(cursor(&handler).is_empty());
    }

    #[test]
    fn collecting_matching_items_skips_locked_container_slots() {
        let (player, mut handler) = handler(WindowType::Generic9x1, false, false);
        handler
            .inventory
            .set_stack(0, ItemStack::new(11, &Item::DIAMOND));
        player.0.set_stack(9, ItemStack::new(2, &Item::DIAMOND));
        player.0.set_stack(10, ItemStack::new(3, &Item::DIAMOND));
        set_cursor(&handler, ItemStack::new(1, &Item::DIAMOND));
        handler.on_slot_click(11, 0, SlotActionType::PickupAll, &player);
        assert_eq!(handler.inventory.get_stack(0).item_count, 11);
        assert!(player.0.get_stack(9).is_empty());
        assert!(player.0.get_stack(10).is_empty());
        assert_eq!(cursor(&handler).item_count, 6);
    }

    #[test]
    fn one_row_and_furnace_clicks_use_client_inventory_offsets() {
        let (player, mut chest) = handler(WindowType::Generic9x1, true, true);
        chest
            .inventory
            .set_stack(8, ItemStack::new(2, &Item::EMERALD));
        player.0.set_stack(9, ItemStack::new(3, &Item::DIAMOND));
        chest.on_slot_click(8, 0, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&chest).item.id, Item::EMERALD.id);
        assert_eq!(player.0.get_stack(9).item_count, 3);
        set_cursor(&chest, ItemStack::EMPTY.clone());
        chest.on_slot_click(9, 0, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&chest).item.id, Item::DIAMOND.id);
        assert!(player.0.get_stack(9).is_empty());

        let (player, mut furnace) = handler(WindowType::Furnace, true, true);
        player.0.set_stack(9, ItemStack::new(4, &Item::DIAMOND));
        player.0.set_stack(8, ItemStack::new(5, &Item::EMERALD));
        furnace.on_slot_click(3, 0, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&furnace).item.id, Item::DIAMOND.id);
        assert!(player.0.get_stack(9).is_empty());
        set_cursor(&furnace, ItemStack::EMPTY.clone());
        furnace.on_slot_click(38, 0, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&furnace).item.id, Item::EMERALD.id);
        assert!(player.0.get_stack(8).is_empty());
    }

    #[test]
    fn crafter_preview_cannot_receive_items_or_shift_transfer() {
        let (player, mut handler) = handler(WindowType::Crafter3x3, true, true);
        assert!(handler.is_slot_valid(45));
        assert!(!handler.is_slot_valid(46));
        set_cursor(&handler, ItemStack::new(4, &Item::COBBLESTONE));
        handler.on_slot_click(45, 0, SlotActionType::Pickup, &player);
        assert!(handler.behaviour.slots[45].get_stack().is_empty());
        assert_eq!(cursor(&handler).item_count, 4);
        set_cursor(&handler, ItemStack::EMPTY.clone());
        handler
            .inventory
            .set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        handler.on_slot_click(0, 0, SlotActionType::QuickMove, &player);
        assert!(handler.inventory.get_stack(0).is_empty());
        assert_eq!(player.0.get_stack(8).item_count, 3);
        assert!(handler.behaviour.slots[45].get_stack().is_empty());
    }

    #[test]
    fn lectern_has_no_player_slots_and_shift_click_is_safe() {
        let (player, mut handler) = handler(WindowType::Lectern, true, true);
        assert!(handler.is_slot_valid(0));
        assert!(!handler.is_slot_valid(1));
        player.0.set_stack(9, ItemStack::new(2, &Item::DIAMOND));
        handler
            .inventory
            .set_stack(0, ItemStack::new(1, &Item::BOOK));
        handler.on_slot_click(0, 0, SlotActionType::QuickMove, &player);
        assert_eq!(handler.inventory.get_stack(0).item.id, Item::BOOK.id);
        assert_eq!(player.0.get_stack(9).item_count, 2);
    }

    #[test]
    fn bundle_item_selection_extracts_selected_entry_and_resets_on_left_pickup() {
        let (player, mut handler) = handler(WindowType::Generic9x1, true, true);
        let mut bundle = ItemStack::new(1, &Item::BUNDLE);
        bundle.set_data_component(BundleContentsImpl::EMPTY);
        handler.inventory.set_stack(0, bundle);

        // 26.3 left-click (`button = 0`) inserts cursor item into bundle in slot.
        set_cursor(&handler, ItemStack::new(2, &Item::DIAMOND));
        handler.on_slot_click(0, 0, SlotActionType::Pickup, &player);
        assert!(cursor(&handler).is_empty());

        set_cursor(&handler, ItemStack::new(3, &Item::EMERALD));
        handler.on_slot_click(0, 0, SlotActionType::Pickup, &player);
        assert!(cursor(&handler).is_empty());
        // Bundle items order: [EMERALD(3), DIAMOND(2)]

        // Select index 1 (DIAMOND) via `set_selected_bundle_item_index`, then right-click (`button = 1`) with empty cursor to extract.
        handler.set_selected_bundle_item_index(0, 1);
        handler.on_slot_click(0, 1, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&handler).item.id, Item::DIAMOND.id);
        assert_eq!(cursor(&handler).item_count, 2);

        // Select index 0 (EMERALD), then left-click (`button = 0`) with empty cursor: picks up bundle AND resets selected_item to -1.
        set_cursor(&handler, ItemStack::EMPTY.clone());
        handler.set_selected_bundle_item_index(0, 0);
        assert_eq!(
            handler
                .inventory
                .get_stack(0)
                .get_data_component::<BundleContentsImpl>()
                .unwrap()
                .get_selected_item_index(),
            0
        );
        handler.on_slot_click(0, 0, SlotActionType::Pickup, &player);
        assert_eq!(cursor(&handler).item.id, Item::BUNDLE.id);
        assert_eq!(
            cursor(&handler)
                .get_data_component::<BundleContentsImpl>()
                .unwrap()
                .get_selected_item_index(),
            BundleContentsImpl::NO_SELECTED_ITEM_INDEX
        );
    }
}
