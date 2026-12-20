use crate::pumpkin::plugin::enchantments::{
    AttributeModifierSlot as WitAttributeModifierSlot, CustomEnchantment as WitCustomEnchantment,
};
use crate::state::PluginHostState;
use pumpkin_data::enchantment::AttributeModifierSlot;
use pumpkin_plugin_host::enchantments::CustomEnchantment;
pub use pumpkin_plugin_host::enchantments::find_vanilla_enchantment;

impl WitCustomEnchantment {
    pub(crate) fn into_host(
        self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<CustomEnchantment> {
        Ok(CustomEnchantment {
            id: self.id,
            description: state.take(self.description)?,
            max_level: self.max_level,
            anvil_cost: self.anvil_cost,
            supported_items: self.supported_items,
            weight: self.weight,
            slots: self.slots.into_iter().map(Into::into).collect(),
            exclusive_set: self.exclusive_set,
        })
    }

    pub(crate) fn from_host(
        state: &mut PluginHostState,
        entry: CustomEnchantment,
    ) -> wasmtime::Result<Self> {
        Ok(Self {
            id: entry.id,
            description: state.add(entry.description)?,
            max_level: entry.max_level,
            anvil_cost: entry.anvil_cost,
            supported_items: entry.supported_items,
            weight: entry.weight,
            slots: entry.slots.into_iter().map(Into::into).collect(),
            exclusive_set: entry.exclusive_set,
        })
    }
}

#[must_use]
pub fn to_wit_slot(slot: &AttributeModifierSlot) -> WitAttributeModifierSlot {
    slot.clone().into()
}
