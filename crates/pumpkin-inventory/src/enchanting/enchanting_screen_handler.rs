use std::any::Any;
use std::sync::Arc;

use crate::inventory::Inventory;
use pumpkin_data::Enchantment;
use pumpkin_data::data_component_impl::{
    EnchantableImpl, MAX_ENCHANTMENT_LEVEL, StoredEnchantmentsImpl,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::tag::{Enchantment as EnchantmentTag, Taggable};
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};

use crate::{
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, offer_or_drop_stack},
    slot::{NormalSlot, Slot},
    window_property::{EnchantmentTable, WindowProperty},
};

struct EnchantingSlot(NormalSlot);

impl Slot for EnchantingSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.0.get_inventory()
    }

    fn get_index(&self) -> usize {
        self.0.get_index()
    }

    fn set_id(&self, id: usize) {
        self.0.set_id(id);
    }

    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }

    fn get_max_item_count(&self) -> u8 {
        1
    }
}

struct LapisSlot(NormalSlot);

fn is_lapis(stack: &ItemStack) -> bool {
    stack.item == &Item::LAPIS_LAZULI
}

impl LapisSlot {
    fn new(inventory: Arc<dyn Inventory>) -> Self {
        Self(NormalSlot::new(inventory, 1))
    }
}

impl Slot for LapisSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.0.get_inventory()
    }

    fn get_index(&self) -> usize {
        self.0.get_index()
    }

    fn set_id(&self, id: usize) {
        self.0.set_id(id);
    }

    fn can_insert(&self, stack: &ItemStack) -> bool {
        is_lapis(stack)
    }

    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }
}

pub struct EnchantingTableScreenHandler {
    pub inventory: Arc<dyn Inventory>,
    behaviour: ScreenHandlerBehaviour,
    pub level_requirements: [i32; 3],
    pub enchantment_id: [i32; 3],
    pub enchantment_level: [i32; 3],
    pub enchantment_seed: i32,
    pub bookshelf_count: i32,
}

impl EnchantingTableScreenHandler {
    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        inventory: &Arc<dyn Inventory>,
        enchantment_seed: i32,
        bookshelf_count: i32,
    ) -> Self {
        let mut handler = Self {
            inventory: inventory.clone(),
            behaviour: ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Enchantment)),
            level_requirements: [0; 3],
            enchantment_id: [-1; 3],
            enchantment_level: [-1; 3],
            enchantment_seed,
            bookshelf_count,
        };

        // Enchanting slots: 0 is item, 1 is lapis
        handler.add_slot(Arc::new(EnchantingSlot(NormalSlot::new(
            inventory.clone(),
            0,
        ))));
        handler.add_slot(Arc::new(LapisSlot::new(inventory.clone())));

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);

        handler
    }

    pub fn update_enchantments(&mut self, player: &dyn InventoryPlayer) {
        let item = self.inventory.get_stack(0);

        if item.is_empty() || item.has_enchantments() {
            for i in 0..3 {
                self.level_requirements[i] = 0;
                self.enchantment_id[i] = -1;
                self.enchantment_level[i] = -1;
            }
        } else {
            let enchantability = item
                .get_data_component::<EnchantableImpl>()
                .map_or(0, |e| e.value);

            if enchantability <= 0 {
                for i in 0..3 {
                    self.level_requirements[i] = 0;
                    self.enchantment_id[i] = -1;
                    self.enchantment_level[i] = -1;
                }
            } else {
                let mut random = LegacyRand::from_seed(self.enchantment_seed as u64);

                for i in 0..3 {
                    let level = self.calculate_level_requirement(&mut random, i);
                    self.level_requirements[i] = level;
                }

                for i in 0..3 {
                    if self.level_requirements[i] > 0 {
                        let mut random = self.create_enchantment_random(i);
                        let enchantments = Self::get_enchantment_list(
                            &mut random,
                            &item,
                            self.level_requirements[i],
                        );
                        if enchantments.is_empty() {
                            self.enchantment_id[i] = -1;
                            self.enchantment_level[i] = -1;
                        } else {
                            let clue_index =
                                random.next_bounded_i32(enchantments.len() as i32) as usize;
                            let clue = enchantments[clue_index];
                            self.enchantment_id[i] = clue.0.id as i32;
                            self.enchantment_level[i] = clue.1;
                        }
                    } else {
                        self.enchantment_id[i] = -1;
                        self.enchantment_level[i] = -1;
                    }
                }

                if player.fire_prepare_item_enchant_event(
                    &item,
                    &mut self.level_requirements,
                    &mut self.enchantment_id,
                    &mut self.enchantment_level,
                    self.bookshelf_count,
                ) {
                    for i in 0..3 {
                        self.level_requirements[i] = 0;
                        self.enchantment_id[i] = -1;
                        self.enchantment_level[i] = -1;
                    }
                }
            }
        }
        self.send_property_updates();
    }

    fn calculate_level_requirement(&self, random: &mut LegacyRand, slot: usize) -> i32 {
        let b = self.bookshelf_count;
        let level = random.next_bounded_i32(8) + 1 + (b >> 1) + random.next_bounded_i32(b + 1);

        match slot {
            0 => (level / 3).max(1),
            1 => (level * 2 / 3 + 7).max(1),
            2 => level.max(b * 2).max(1),
            _ => 0,
        }
    }

    const fn create_enchantment_random(&self, slot: usize) -> LegacyRand {
        LegacyRand::from_seed(self.enchantment_seed.wrapping_add(slot as i32) as u64)
    }

    fn get_enchantment_list(
        random: &mut LegacyRand,
        item: &ItemStack,
        level: i32,
    ) -> Vec<(&'static Enchantment, i32)> {
        let enchantability = item
            .get_data_component::<EnchantableImpl>()
            .map_or(0, |e| e.value);
        let mut enchant_level = level
            + 1
            + random.next_bounded_i32(enchantability / 4 + 1)
            + random.next_bounded_i32(enchantability / 4 + 1);
        let bonus = (random.next_f32() + random.next_f32() - 1.0) * 0.15;
        enchant_level = (enchant_level as f32 * (1.0 + bonus)).round() as i32;
        enchant_level = enchant_level.max(1);

        let is_book = item.item == &Item::BOOK;
        let mut available = Vec::new();
        for enchant in Enchantment::all() {
            if enchant.has_tag(&EnchantmentTag::MINECRAFT_IN_ENCHANTING_TABLE)
                && (is_book || enchant.can_enchant(item.item))
            {
                for l in (1..=enchant.max_level).rev() {
                    if enchant_level >= enchant.min_cost.calculate(l)
                        && enchant_level <= enchant.max_cost.calculate(l)
                    {
                        available.push((*enchant, l));
                        break;
                    }
                }
            }
        }

        if available.is_empty() {
            return Vec::new();
        }

        let total_weight: i32 = available.iter().map(|(e, _)| e.weight).sum();
        if total_weight <= 0 {
            return Vec::new();
        }

        let mut weight = random.next_bounded_i32(total_weight);
        let mut selected = None;
        for (e, l) in &available {
            weight -= e.weight;
            if weight < 0 {
                selected = Some((*e, *l));
                break;
            }
        }

        let mut result = Vec::new();
        if let Some(s) = selected {
            result.push(s);

            // Add more?
            let mut current_level = enchant_level;
            while random.next_bounded_i32(50) <= (current_level + 1) / 2 {
                available.retain(|(e, _)| {
                    for (se, _) in &result {
                        if !e.are_compatible(se) {
                            return false;
                        }
                    }
                    true
                });

                if available.is_empty() {
                    break;
                }

                let total_weight: i32 = available.iter().map(|(e, _)| e.weight).sum();
                let mut weight = random.next_bounded_i32(total_weight);
                for (e, l) in &available {
                    weight -= e.weight;
                    if weight < 0 {
                        result.push((*e, *l));
                        break;
                    }
                }
                current_level /= 2;
            }
        }

        // Vanilla removes one selected enchantment from books before choosing the clue.
        if is_book && result.len() > 1 {
            let index = random.next_bounded_i32(result.len() as i32) as usize;
            result.remove(index);
        }

        result
    }

    fn send_property_updates(&self) {
        if let Some(sync_handler) = self.behaviour.sync_handler.as_ref() {
            for i in 0..3 {
                let (id, val) = WindowProperty::new(
                    EnchantmentTable::LevelRequirement { slot: i as u8 },
                    self.level_requirements[i] as i16,
                )
                .into_tuple();
                sync_handler.update_property(&self.behaviour, id as i32, val as i32);

                let (id, val) = WindowProperty::new(
                    EnchantmentTable::EnchantmentId { slot: i as u8 },
                    self.enchantment_id[i] as i16,
                )
                .into_tuple();
                sync_handler.update_property(&self.behaviour, id as i32, val as i32);

                let (id, val) = WindowProperty::new(
                    EnchantmentTable::EnchantmentLevel { slot: i as u8 },
                    self.enchantment_level[i] as i16,
                )
                .into_tuple();
                sync_handler.update_property(&self.behaviour, id as i32, val as i32);
            }

            let (id, val) = WindowProperty::new(
                EnchantmentTable::EnchantmentSeed,
                (self.enchantment_seed & 0xFFFF) as i16,
            )
            .into_tuple();
            sync_handler.update_property(&self.behaviour, id as i32, val as i32);
        }
    }
}

impl ScreenHandler for EnchantingTableScreenHandler {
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

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        self.inventory.on_close();
        // Return items to player
        for i in 0..2 {
            let stack = self.inventory.remove_stack(i);
            if !stack.is_empty() {
                offer_or_drop_stack(player, stack);
            }
        }
    }

    fn on_button_click(&mut self, player: &dyn InventoryPlayer, id: i32) -> bool {
        if !(0..3).contains(&id) {
            return false;
        }

        let level_req = self.level_requirements[id as usize];
        if level_req <= 0 {
            return false;
        }
        if !player.is_creative() && player.experience_level() < level_req.max(id + 1) {
            return false;
        }

        let mut lapis_stack = self.inventory.get_stack(1);
        let lapis_cost = (id + 1) as u8;

        if !player.is_creative()
            && (lapis_stack.is_empty()
                || !is_lapis(&lapis_stack)
                || lapis_stack.item_count < lapis_cost)
        {
            return false;
        }

        // Perform enchantment
        let mut item_stack = self.inventory.get_stack(0);

        if item_stack.is_empty() || item_stack.has_enchantments() {
            return false;
        }

        let mut random = self.create_enchantment_random(id as usize);
        let mut enchantments = Self::get_enchantment_list(&mut random, &item_stack, level_req);

        if enchantments.is_empty() {
            return false;
        }

        if player.fire_enchant_item_event(&item_stack, id, level_req, &mut enchantments)
            || enchantments.is_empty()
        {
            return false;
        }

        if !player.is_creative() {
            player.add_experience_levels(-(id + 1));
            lapis_stack.decrement(lapis_cost);
            self.inventory.set_stack(1, lapis_stack);
        }

        if item_stack.item == &Item::BOOK {
            item_stack = item_stack.transmute_copy(&Item::ENCHANTED_BOOK, item_stack.item_count);
            if let Some(stored) = item_stack.get_data_component_mut::<StoredEnchantmentsImpl>() {
                let stored = stored.enchantment.to_mut();
                for (enchant, level) in enchantments {
                    if level > 0 {
                        let level = level.min(MAX_ENCHANTMENT_LEVEL);
                        if let Some((_, old_level)) =
                            stored.iter_mut().find(|(existing, _)| *existing == enchant)
                        {
                            *old_level = (*old_level).max(level);
                        } else {
                            stored.push((enchant, level));
                        }
                    }
                }
            }
        } else {
            for (enchant, level) in enchantments {
                item_stack.add_enchantment(enchant, level as u16);
            }
        }
        self.inventory.set_stack(0, item_stack);

        // Update seed
        player.set_enchantment_seed(rand::random());
        self.enchantment_seed = player.enchantment_seed();

        self.update_enchantments(player);
        self.send_content_updates();

        // Vanilla plays the table use sound at a random pitch in [0.9, 1.0)
        let pitch = rand::random::<f32>().mul_add(0.1, 0.9);
        player.play_block_sound(Sound::BlockEnchantmentTableUse, pitch);

        player.increment_stat(
            StatisticCategory::Custom,
            CustomStatistic::EnchantItem as i32,
            1,
        );

        player.on_enchanted_item(level_req);

        true
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let mut stack_left = ItemStack::EMPTY.clone();
        let slot = self.get_behaviour().slots[slot_index as usize].clone();

        if slot.has_stack() {
            let mut slot_stack = slot.get_stack();
            stack_left = slot_stack.clone();

            if slot_index < 2 {
                // From enchanting to player
                if !self.insert_item(
                    &mut slot_stack,
                    2,
                    self.get_behaviour().slots.len() as i32,
                    true,
                ) {
                    return ItemStack::EMPTY.clone();
                }
            } else {
                // From player to enchanting
                // Lapis check
                if slot_stack.item == &Item::LAPIS_LAZULI {
                    if !self.insert_item(&mut slot_stack, 1, 2, false) {
                        return ItemStack::EMPTY.clone();
                    }
                } else if !self.insert_item(&mut slot_stack, 0, 1, false) {
                    return ItemStack::EMPTY.clone();
                }
            }

            if slot_stack.is_empty() {
                slot.set_stack(ItemStack::EMPTY.clone());
            } else {
                slot.set_stack(slot_stack);
            }

            // CRITICAL FIX: Ensure the client is notified when shift-clicking items into the slots
            self.update_enchantments(player);
        }

        stack_left
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: pumpkin_protocol::java::server::play::SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        self.internal_on_slot_click(slot_index, button, action_type, player);
        if slot_index == 0 || slot_index == 1 {
            self.update_enchantments(player);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_equipment::EntityEquipment;
    use crate::inventory::SimpleInventory;
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_protocol::java::client::play::{
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetPlayerInventory, CSetSelectedSlot,
    };
    use std::borrow::Cow;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicI32, Ordering};

    struct DummyPlayer {
        exp_level: AtomicI32,
        seed: AtomicI32,
        inventory: Arc<PlayerInventory>,
        cancel_enchantment: bool,
        enchantments_override: Option<Vec<(&'static Enchantment, i32)>>,
    }

    impl DummyPlayer {
        fn new() -> Self {
            Self {
                exp_level: AtomicI32::new(35),
                seed: AtomicI32::new(0),
                inventory: Arc::new(PlayerInventory::new(
                    Arc::new(Mutex::new(EntityEquipment::new())),
                    Arc::new(rustc_hash::FxHashMap::default()),
                )),
                cancel_enchantment: false,
                enchantments_override: None,
            }
        }
    }

    impl InventoryPlayer for DummyPlayer {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn drop_item(&self, _item: ItemStack, _retain_ownership: bool) {}

        fn is_creative(&self) -> bool {
            false
        }

        fn has_infinite_materials(&self) -> bool {
            false
        }

        fn experience_level(&self) -> i32 {
            self.exp_level.load(Ordering::Relaxed)
        }

        fn add_experience_levels(&self, levels: i32) {
            self.exp_level.fetch_add(levels, Ordering::Relaxed);
        }

        fn enchantment_seed(&self) -> i32 {
            self.seed.load(Ordering::Relaxed)
        }

        fn set_enchantment_seed(&self, seed: i32) {
            self.seed.store(seed, Ordering::Relaxed);
        }

        fn get_inventory(&self) -> Arc<PlayerInventory> {
            self.inventory.clone()
        }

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

        fn enqueue_equipment_change(
            &self,
            _slot: &pumpkin_data::data_component_impl::EquipmentSlot,
            _stack: &ItemStack,
        ) {
        }

        fn award_experience(&self, _amount: i32) {}

        fn increment_stat(&self, _category: StatisticCategory, _stat_id: i32, _amount: i32) {}

        fn play_block_sound(&self, _sound: Sound, _pitch: f32) {}

        fn fire_enchant_item_event(
            &self,
            _item: &ItemStack,
            _option: i32,
            _exp_level_cost: i32,
            enchantments_to_add: &mut Vec<(&'static Enchantment, i32)>,
        ) -> bool {
            if let Some(enchantments) = &self.enchantments_override {
                enchantments_to_add.clone_from(enchantments);
            }
            self.cancel_enchantment
        }
    }

    fn create_handler(player: &DummyPlayer, item: ItemStack) -> EnchantingTableScreenHandler {
        let inventory: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(2));
        inventory.set_stack(0, item);
        inventory.set_stack(1, ItemStack::new(3, &Item::LAPIS_LAZULI));
        let mut handler = EnchantingTableScreenHandler::new(
            1,
            &player.inventory,
            &inventory,
            player.enchantment_seed(),
            15,
        );
        handler.update_enchantments(player);
        handler
    }

    #[test]
    fn lapis_slot_only_accepts_lapis_lazuli() {
        assert!(is_lapis(&ItemStack::new(1, &Item::LAPIS_LAZULI)));
        assert!(!is_lapis(&ItemStack::new(1, &Item::DIRT)));
    }

    #[test]
    fn enchanting_a_book_stores_enchantments_and_preserves_components() {
        let player = DummyPlayer::new();
        let mut book = ItemStack::new(1, &Item::BOOK);
        book.set_custom_name("Field notes".to_owned());
        book.remove_data_component(DataComponent::Lore);
        let mut handler = create_handler(&player, book);

        assert!(handler.enchantment_id.iter().all(|id| *id >= 0));
        assert!(handler.enchantment_level.iter().all(|level| *level > 0));
        let clue = (handler.enchantment_id[0], handler.enchantment_level[0]);
        assert!(handler.on_button_click(&player, 0));

        let result = handler.inventory.get_stack(0);
        assert_eq!(result.item, &Item::ENCHANTED_BOOK);
        assert_eq!(result.item_count, 1);
        assert_eq!(result.get_hover_name(), "Field notes");
        assert!(!result.has_data_component(DataComponent::Lore));
        assert!(!result.has_enchantments());
        let stored = result
            .get_data_component::<StoredEnchantmentsImpl>()
            .unwrap();
        assert!(
            stored.enchantment.iter().any(|(enchantment, level)| {
                enchantment.id as i32 == clue.0 && *level == clue.1
            })
        );
        assert_eq!(player.experience_level(), 34);
        assert_eq!(handler.inventory.get_stack(1).item_count, 2);
        assert_eq!(handler.level_requirements, [0; 3]);
        assert_eq!(handler.enchantment_id, [-1; 3]);
        assert_eq!(handler.enchantment_level, [-1; 3]);
    }

    #[test]
    fn enchanting_a_sword_keeps_standard_enchantments() {
        let player = DummyPlayer::new();
        let mut handler = create_handler(&player, ItemStack::new(1, &Item::DIAMOND_SWORD));

        assert!(handler.enchantment_id.iter().all(|id| *id >= 0));
        assert!(handler.on_button_click(&player, 0));

        let result = handler.inventory.get_stack(0);
        assert_eq!(result.item, &Item::DIAMOND_SWORD);
        assert!(result.has_enchantments());
        assert!(
            result
                .get_data_component::<StoredEnchantmentsImpl>()
                .is_none()
        );
        assert_eq!(player.experience_level(), 34);
        assert_eq!(handler.inventory.get_stack(1).item_count, 2);
    }

    #[test]
    fn cancelling_book_enchanting_keeps_the_book_and_costs() {
        let player = DummyPlayer {
            cancel_enchantment: true,
            ..DummyPlayer::new()
        };
        let mut handler = create_handler(&player, ItemStack::new(1, &Item::BOOK));

        assert!(handler.enchantment_id.iter().all(|id| *id >= 0));
        assert!(!handler.on_button_click(&player, 0));

        let result = handler.inventory.get_stack(0);
        assert_eq!(result.item, &Item::BOOK);
        assert_eq!(result.item_count, 1);
        assert!(result.patch.is_empty());
        assert_eq!(player.experience_level(), 35);
        assert_eq!(handler.inventory.get_stack(1).item_count, 3);
        assert_eq!(player.enchantment_seed(), 0);
    }

    #[test]
    fn quick_move_only_places_one_book_in_the_enchanting_slot() {
        let player = DummyPlayer::new();
        let mut handler = create_handler(&player, ItemStack::EMPTY.clone());
        player
            .inventory
            .set_stack(9, ItemStack::new(64, &Item::BOOK));

        assert!(!handler.quick_move(&player, 2).is_empty());
        assert_eq!(handler.inventory.get_stack(0).item_count, 1);
        assert_eq!(player.inventory.get_stack(9).item_count, 63);

        assert!(handler.quick_move(&player, 2).is_empty());
        assert_eq!(handler.inventory.get_stack(0).item_count, 1);
        assert_eq!(player.inventory.get_stack(9).item_count, 63);
    }

    #[test]
    fn zero_cost_enchanting_offer_is_rejected() {
        let player = DummyPlayer::new();
        let mut handler = create_handler(&player, ItemStack::new(1, &Item::BOOK));
        handler.level_requirements[0] = 0;

        assert!(!handler.on_button_click(&player, 0));

        let result = handler.inventory.get_stack(0);
        assert_eq!(result.item, &Item::BOOK);
        assert_eq!(result.item_count, 1);
        assert_eq!(handler.inventory.get_stack(1).item_count, 3);
        assert_eq!(player.experience_level(), 35);
        assert_eq!(player.enchantment_seed(), 0);
    }

    #[test]
    fn enchanting_requires_the_button_cost_in_survival() {
        let player = DummyPlayer::new();
        let mut handler = create_handler(&player, ItemStack::new(1, &Item::BOOK));

        player.exp_level.store(2, Ordering::Relaxed);
        handler.level_requirements[2] = 1;

        assert!(!handler.on_button_click(&player, 2));

        let result = handler.inventory.get_stack(0);
        assert_eq!(result.item, &Item::BOOK);
        assert_eq!(result.item_count, 1);
        assert_eq!(handler.inventory.get_stack(1).item_count, 3);
        assert_eq!(player.experience_level(), 2);
        assert_eq!(player.enchantment_seed(), 0);
    }

    #[test]
    fn book_enchanting_merges_stored_levels_and_respects_component_removal() {
        for remove_stored in [false, true] {
            let player = DummyPlayer {
                enchantments_override: Some(vec![
                    (&Enchantment::SHARPNESS, 2),
                    (&Enchantment::UNBREAKING, i32::MAX),
                    (&Enchantment::EFFICIENCY, 0),
                    (&Enchantment::PROTECTION, -1),
                ]),
                ..DummyPlayer::new()
            };
            let mut book = ItemStack::new(1, &Item::BOOK);
            book.set_data_component(StoredEnchantmentsImpl {
                enchantment: Cow::Owned(vec![
                    (&Enchantment::SHARPNESS, 4),
                    (&Enchantment::MENDING, 1),
                ]),
            });
            if remove_stored {
                book.remove_data_component(DataComponent::StoredEnchantments);
            }
            let mut handler = create_handler(&player, book);

            assert!(handler.on_button_click(&player, 0));

            let result = handler.inventory.get_stack(0);
            assert_eq!(result.item, &Item::ENCHANTED_BOOK);
            assert!(!result.has_enchantments());
            let stored = result.get_data_component::<StoredEnchantmentsImpl>();
            if remove_stored {
                assert!(stored.is_none());
            } else {
                let enchantments = &stored.unwrap().enchantment;
                assert_eq!(enchantments.len(), 3);
                assert!(enchantments.contains(&(&Enchantment::SHARPNESS, 4)));
                assert!(enchantments.contains(&(&Enchantment::MENDING, 1)));
                assert!(enchantments.contains(&(&Enchantment::UNBREAKING, MAX_ENCHANTMENT_LEVEL)));
            }
        }
    }
}
