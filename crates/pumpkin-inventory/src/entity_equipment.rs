//! Entity equipment management.
//!
//! This module handles the storage and management of entity equipment slots,
//! such as armor (head, chest, legs, feet) and off-hand items.
//!
//! Equipment is stored separately from the main inventory and is visible on
//! the entity model (armor is rendered on the player, held items are visible
//! in hands).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use pumpkin_data::data_component_impl::{EquipmentSlot, MobVisibilityImpl};
use pumpkin_data::item_stack::ItemStack;

/// Active count of equipped stacks with `mob_visibility > 1.0`.
static HIGH_MOB_VISIBILITY_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn is_high_mob_visibility(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && stack
            .get_data_component::<MobVisibilityImpl>()
            .is_some_and(|vis| vis.visibility > 1.0)
}

/// Returns `true` if any entity currently has an item equipped that increases mob visibility above `1.0`.
#[must_use]
pub fn has_high_mob_visibility_equipped() -> bool {
    HIGH_MOB_VISIBILITY_COUNT.load(Ordering::Acquire) > 0
}

/// Equipment storage for an entity.
///
/// Stores items equipped in armor slots (head, chest, legs, feet) and
/// the off-hand slot. Equipment is separate from the main inventory
/// and affects entity appearance and stats.
///
/// See also: [`EquipmentSlot`](EquipmentSlot)
// EntityEquipment.java
#[derive(Default)]
pub struct EntityEquipment {
    /// Map of equipment slots to their equipped items.
    ///
    /// Keys are equipment slot types (head, chest, legs, feet, off-hand).
    pub equipment: HashMap<EquipmentSlot, ItemStack>,
}

impl Clone for EntityEquipment {
    fn clone(&self) -> Self {
        let high = self
            .equipment
            .values()
            .filter(|stack| is_high_mob_visibility(stack))
            .count();
        if high > 0 {
            HIGH_MOB_VISIBILITY_COUNT.fetch_add(high, Ordering::Release);
        }
        Self {
            equipment: self.equipment.clone(),
        }
    }
}

impl Drop for EntityEquipment {
    fn drop(&mut self) {
        let high = self
            .equipment
            .values()
            .filter(|stack| is_high_mob_visibility(stack))
            .count();
        if high > 0 {
            HIGH_MOB_VISIBILITY_COUNT.fetch_sub(high, Ordering::AcqRel);
        }
    }
}

impl EntityEquipment {
    /// Creates a new empty equipment storage.
    #[must_use]
    pub fn new() -> Self {
        Self {
            equipment: HashMap::new(),
        }
    }

    /// Equips an item in a slot, returning the previous item.
    ///
    /// # Arguments
    /// - `slot` - The equipment slot
    /// - `stack` - The item to equip
    ///
    /// # Returns
    /// The previously equipped item, or an empty stack if the slot was empty.
    pub fn put(&mut self, slot: &EquipmentSlot, stack: ItemStack) -> ItemStack {
        let new_high = is_high_mob_visibility(&stack);
        if new_high {
            HIGH_MOB_VISIBILITY_COUNT.fetch_add(1, Ordering::Release);
        }
        let previous = self
            .equipment
            .insert(slot.clone(), stack)
            .unwrap_or_else(|| ItemStack::EMPTY.clone());
        if is_high_mob_visibility(&previous) {
            HIGH_MOB_VISIBILITY_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
        previous
    }

    /// Gets the item in a slot.
    ///
    /// # Returns
    /// The equipped item, or an empty stack if nothing is equipped.
    #[must_use]
    pub fn get(&self, slot: &EquipmentSlot) -> ItemStack {
        self.equipment
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    /// Checks if all equipment slots are empty.
    pub fn is_empty(&self) -> bool {
        self.equipment.values().all(ItemStack::is_empty)
    }

    /// Takes all equipped items out of this storage.
    pub fn take_all(&mut self) -> HashMap<EquipmentSlot, ItemStack> {
        let taken = std::mem::take(&mut self.equipment);
        let high = taken
            .values()
            .filter(|stack| is_high_mob_visibility(stack))
            .count();
        if high > 0 {
            HIGH_MOB_VISIBILITY_COUNT.fetch_sub(high, Ordering::AcqRel);
        }
        taken
    }

    /// Clears all equipped items.
    pub fn clear(&mut self) {
        let high = self
            .equipment
            .values()
            .filter(|stack| is_high_mob_visibility(stack))
            .count();
        if high > 0 {
            HIGH_MOB_VISIBILITY_COUNT.fetch_sub(high, Ordering::AcqRel);
        }
        self.equipment.clear();
    }

    // TODO: tick - Equipment updates, durability damage, etc.
}
