//! Attributes and their modifiers, like `effect` for status effects.

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use pumpkin_data::AttributeModifierSlot;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::EquipmentSlot;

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
pub use modifier::{Modifier, ModifierId, ModifierOperation, ModifierSpec};
pub use nbt::{apply_attributes, pack_attributes};
pub use sync::{
    bedrock_attribute_name, bedrock_attribute_update, bedrock_synced_attributes,
    java_attribute_update,
};

/// How many attributes exist: the capacity of per-tick scratch lists over them.
pub const ATTRIBUTE_COUNT: usize = Attributes::ALL.len();

/// Behaviour an attribute has beyond its value, like `MobEffect` for effects.
pub trait AttributeBehaviour: Send + Sync {
    /// Vanilla `LivingEntity.onAttributeUpdated`, after the attribute's value changed.
    fn on_updated(&self, living: &LivingEntity, caller: &dyn EntityBase);
}

/// Attributes with behaviour beyond their value.
static ATTRIBUTE_BEHAVIOURS: &[(&Attributes, &dyn AttributeBehaviour)] = &[
    (&Attributes::MAX_HEALTH, &max_health::MaxHealth),
    (&Attributes::MAX_ABSORPTION, &max_absorption::MaxAbsorption),
];

#[must_use]
pub fn get_attribute_behaviour(id: u8) -> Option<&'static dyn AttributeBehaviour> {
    ATTRIBUTE_BEHAVIOURS
        .iter()
        .find(|(attribute, _)| attribute.id == id)
        .map(|&(_, behaviour)| behaviour)
}

#[must_use]
pub fn attributes_by_id(id: u8) -> Option<&'static Attributes> {
    // `ALL` is ordered by id.
    Attributes::ALL
        .get(usize::from(id))
        .filter(|attr| attr.id == id)
        .or_else(|| Attributes::ALL.iter().find(|attr| attr.id == id))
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
