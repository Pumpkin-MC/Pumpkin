//! Attributes and their modifiers, like `effect` for status effects.

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use pumpkin_data::AttributeModifierSlot;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::EquipmentSlot;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

pub mod armor;
mod instance;
pub mod living;
mod map;
pub mod max_absorption;
pub mod max_health;
mod modifier;
pub mod movement_speed;
mod nbt;
mod sync;

pub use instance::AttributeInstance;
pub use map::AttributeMap;
use modifier::modifier_value;
pub use modifier::{ApprovedRemoval, Modifier, ModifierId, ModifierOperation, ModifierSpec};
pub use nbt::{apply_attributes, pack_attributes};
use sync::{bedrock_attribute_update, bedrock_synced_attributes, java_attribute_update};

/// How many attributes exist: the capacity of per-tick scratch lists over them.
pub const ATTRIBUTE_COUNT: usize = Attributes::ALL.len();

/// Remembers the last change plugins cancelled, so behaviour that asks for a change every
/// tick asks again only once it wants something else.
pub struct CancelledChange(AtomicU64);

impl CancelledChange {
    const NONE: u64 = u64::MAX;

    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicU64::new(Self::NONE))
    }

    /// Runs `change`, which returns whether it was applied, for the change `key` names,
    /// unless that very change was cancelled last time.
    pub fn attempt(&self, key: u64, change: impl FnOnce() -> bool) {
        if self.0.load(Relaxed) == key {
            return;
        }
        let applied = change();
        self.0
            .store(if applied { Self::NONE } else { key }, Relaxed);
    }
}

impl Default for CancelledChange {
    fn default() -> Self {
        Self::new()
    }
}

/// Behaviour an attribute has beyond its value, like `MobEffect` for effects.
trait AttributeBehaviour: Send + Sync {
    /// Vanilla `LivingEntity.onAttributeUpdated`, after the attribute's value changed.
    fn on_updated(&self, living: &LivingEntity, caller: &dyn EntityBase);
}

/// Attributes with behaviour beyond their value.
static ATTRIBUTE_BEHAVIOURS: &[(&Attributes, &dyn AttributeBehaviour)] = &[
    (&Attributes::MAX_HEALTH, &max_health::MaxHealth),
    (&Attributes::MAX_ABSORPTION, &max_absorption::MaxAbsorption),
];

fn get_attribute_behaviour(id: u8) -> Option<&'static dyn AttributeBehaviour> {
    ATTRIBUTE_BEHAVIOURS
        .iter()
        .find(|(attribute, _)| attribute.id == id)
        .map(|&(_, behaviour)| behaviour)
}

/// Attribute ids are registry ids, so `ALL`, ordered by id, holds each one at its id.
fn attributes_by_id(id: u8) -> Option<&'static Attributes> {
    Attributes::ALL.get(usize::from(id))
}

#[must_use]
pub const fn attribute_modifier_slot_matches(
    modifier_slot: &AttributeModifierSlot,
    equipment_slot: &EquipmentSlot,
) -> bool {
    match modifier_slot {
        AttributeModifierSlot::Any => true,
        AttributeModifierSlot::MainHand => matches!(equipment_slot, EquipmentSlot::MainHand(_)),
        AttributeModifierSlot::OffHand => matches!(equipment_slot, EquipmentSlot::OffHand(_)),
        AttributeModifierSlot::Hand => {
            matches!(
                equipment_slot,
                EquipmentSlot::MainHand(_) | EquipmentSlot::OffHand(_)
            )
        }
        AttributeModifierSlot::Feet => matches!(equipment_slot, EquipmentSlot::Feet(_)),
        AttributeModifierSlot::Legs => matches!(equipment_slot, EquipmentSlot::Legs(_)),
        AttributeModifierSlot::Chest => matches!(equipment_slot, EquipmentSlot::Chest(_)),
        AttributeModifierSlot::Head => matches!(equipment_slot, EquipmentSlot::Head(_)),
        // Vanilla `EquipmentSlot.isArmor` includes the body slot.
        AttributeModifierSlot::Armor => matches!(
            equipment_slot,
            EquipmentSlot::Feet(_)
                | EquipmentSlot::Legs(_)
                | EquipmentSlot::Chest(_)
                | EquipmentSlot::Head(_)
                | EquipmentSlot::Body(_)
        ),
        AttributeModifierSlot::Body => matches!(equipment_slot, EquipmentSlot::Body(_)),
        AttributeModifierSlot::Saddle => matches!(equipment_slot, EquipmentSlot::Saddle(_)),
    }
}

#[cfg(test)]
mod tests {
    use super::{CancelledChange, attributes_by_id};
    use pumpkin_data::attributes::Attributes;

    #[test]
    fn every_attribute_is_found_by_its_id() {
        for attribute in Attributes::ALL {
            assert_eq!(attributes_by_id(attribute.id), Some(attribute));
        }
    }

    #[test]
    fn a_cancelled_change_is_asked_again_only_once_it_differs() {
        let change = CancelledChange::new();
        let mut asked = 0;
        change.attempt(1, || {
            asked += 1;
            false
        });
        change.attempt(1, || {
            asked += 1;
            true
        });
        assert_eq!(asked, 1);
        change.attempt(2, || {
            asked += 1;
            true
        });
        // Applied: the same change may be asked for again.
        change.attempt(2, || {
            asked += 1;
            true
        });
        assert_eq!(asked, 3);
    }
}
