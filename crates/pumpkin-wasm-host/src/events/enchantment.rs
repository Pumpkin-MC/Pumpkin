use super::{PluginHostState, Resource, take_event_resource};
use crate::pumpkin::plugin::event::EnchantmentOffer;
use pumpkin_core::plugin::enchantment::prepare_item_enchant::PrepareItemEnchantEvent;
use pumpkin_data::item_stack::ItemStack;

pub(super) fn take_item(
    state: &mut PluginHostState,
    item: Resource<crate::pumpkin::plugin::item_stack::ItemStack>,
) -> wasmtime::Result<ItemStack> {
    let item = take_event_resource(state, item)?;
    Ok(item.try_lock()?.clone())
}

pub(super) fn offers(event: &PrepareItemEnchantEvent) -> Vec<EnchantmentOffer> {
    (0..3)
        .map(|i| EnchantmentOffer {
            cost: event.level_requirements[i],
            enchantment_id: event.enchantment_id[i],
            enchantment_level: event.enchantment_level[i],
        })
        .collect()
}

pub(super) fn decode_offers(offers: Vec<EnchantmentOffer>) -> ([i32; 3], [i32; 3], [i32; 3]) {
    let mut level_requirements = [0; 3];
    let mut enchantment_id = [-1; 3];
    let mut enchantment_level = [-1; 3];
    for (i, offer) in offers.into_iter().enumerate().take(3) {
        level_requirements[i] = offer.cost;
        enchantment_id[i] = offer.enchantment_id;
        enchantment_level[i] = offer.enchantment_level;
    }

    (level_requirements, enchantment_id, enchantment_level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_offers_keep_sentinels_and_extra_offers_are_ignored() {
        let offer = |cost| EnchantmentOffer {
            cost,
            enchantment_id: 8,
            enchantment_level: 2,
        };
        assert_eq!(
            decode_offers(vec![offer(4)]),
            ([4, 0, 0], [8, -1, -1], [2, -1, -1])
        );
        assert_eq!(decode_offers((1..=4).map(offer).collect()).0, [1, 2, 3]);
    }
}
