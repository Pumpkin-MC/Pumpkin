//! Furnace-like slot implementations.
//!
//! This module provides specialized slot types for furnace-like containers.
//! Furnaces have three slots with specific behaviors:
//! - Input slot (top): Accepts any smeltable item
//! - Fuel slot (bottom): Only accepts fuel items (coal, charcoal, etc.)
//! - Output slot: Cannot receive items, awards experience when items are taken

use std::sync::{Arc, atomic::AtomicU8};

use crate::{
    crafting::recipe_provider::RecipeProvider, inventory::Inventory,
    window_property::ExperienceContainer,
};
use pumpkin_data::{
    data_component_impl::CookingFuelImpl, item::Item, statistic::StatisticCategory,
};

use tracing::debug;

use crate::{screen_handler::InventoryPlayer, slot::Slot};

/// Type of furnace slot.
#[derive(Debug, Clone, Copy)]
pub enum FurnaceLikeSlotType {
    /// Input slot (top) - accepts items to smelt.
    Top = 0,
    /// Fuel slot (bottom) - accepts fuel items.
    Bottom = 1,
}

/// Slot for furnace input or fuel.
///
/// The input slot accepts any item, while the fuel slot only accepts
/// valid fuel items (and empty buckets for lava fuel).
pub struct FurnaceLikeSlot {
    pub inventory: Arc<dyn Inventory>,
    pub slot_type: FurnaceLikeSlotType,
    pub index: usize,
    pub id: AtomicU8,
    pub recipe_provider: Option<Arc<dyn RecipeProvider>>,
}

impl FurnaceLikeSlot {
    /// Creates a new furnace slot.
    ///
    /// # Arguments
    /// - `inventory` - The furnace's inventory
    /// - `slot_type` - Whether this is the input (Top) or fuel (Bottom) slot
    pub fn new(inventory: Arc<dyn Inventory>, slot_type: FurnaceLikeSlotType) -> Self {
        Self::with_recipe_provider(inventory, slot_type, None)
    }

    pub fn with_recipe_provider(
        inventory: Arc<dyn Inventory>,
        slot_type: FurnaceLikeSlotType,
        recipe_provider: Option<Arc<dyn RecipeProvider>>,
    ) -> Self {
        Self {
            inventory,
            slot_type,
            index: slot_type as usize,
            id: AtomicU8::new(0),
            recipe_provider,
        }
    }
}

impl Slot for FurnaceLikeSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id
            .store(id as u8, std::sync::atomic::Ordering::Relaxed);
    }

    /// Restricts inserts based on slot type.
    ///
    /// - Top slot: accepts any item (smeltables)
    /// - Bottom slot: only accepts fuel items and buckets
    fn can_insert(&self, stack: &pumpkin_data::item_stack::ItemStack) -> bool {
        match self.slot_type {
            FurnaceLikeSlotType::Top => true,
            FurnaceLikeSlotType::Bottom => {
                stack.get_data_component::<CookingFuelImpl>().is_some()
                    || stack.item.id == Item::BUCKET.id
                    || self
                        .recipe_provider
                        .as_ref()
                        .is_some_and(|p| p.get_fuel_burn_ticks_for_stack(stack).is_some())
            }
        }
    }

    fn get_max_item_count_for_stack(&self, stack: &pumpkin_data::item_stack::ItemStack) -> u8 {
        match self.slot_type {
            FurnaceLikeSlotType::Bottom if stack.item.id == Item::BUCKET.id => 1,
            _ => self.get_max_item_count().min(stack.get_max_stack_size()),
        }
    }

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

/// Output slot for furnace-like containers.
///
/// This slot cannot receive items directly (items are placed here by smelting).
/// When items are taken from this slot, the player receives experience
/// based on the smelting recipes used.
pub struct FurnaceOutputSlot {
    pub inventory: Arc<dyn Inventory>,
    pub experience_container: Arc<dyn ExperienceContainer>,
    pub id: AtomicU8,
}

impl FurnaceOutputSlot {
    /// Creates a new furnace output slot.
    ///
    /// # Arguments
    /// - `inventory` - The furnace's inventory
    /// - `experience_container` - Container that tracks accumulated experience
    pub fn new(
        inventory: Arc<dyn Inventory>,
        experience_container: Arc<dyn ExperienceContainer>,
    ) -> Self {
        Self {
            inventory,
            experience_container,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for FurnaceOutputSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        2 // Output slot is always index 2
    }

    fn set_id(&self, id: usize) {
        self.id
            .store(id as u8, std::sync::atomic::Ordering::Relaxed);
    }

    /// Awards experience when items are taken from this slot.
    fn on_take_item(
        &self,
        player: &dyn InventoryPlayer,
        stack: &pumpkin_data::item_stack::ItemStack,
    ) {
        debug!("FurnaceOutputSlot: on_take_item called");
        player.increment_stat(
            StatisticCategory::Crafted,
            stack.item.id as i32,
            stack.item_count as i32,
        );
        let (experience, recipes) = self.experience_container.extract_experience_and_recipes();
        debug!("FurnaceOutputSlot: extracted experience = {experience}");
        if experience > 0 {
            debug!("FurnaceOutputSlot: awarding {experience} xp to player");
            player.award_experience(experience);
        }
        if !recipes.is_empty() {
            player.on_recipes_smelted(recipes);
        }
        self.mark_dirty();
    }

    /// Output slot cannot receive inserted items.
    fn can_insert(&self, _stack: &pumpkin_data::item_stack::ItemStack) -> bool {
        // Cannot insert items into the output slot
        false
    }

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}
