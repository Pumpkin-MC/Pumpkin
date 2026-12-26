//! Vanilla `ItemRenameFix` for explorer maps (data version 5012).

use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext, ensure_namespaced, fixes::util::visit_item_stacks};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_item_stacks(fix_type, nbt, &mut |item| {
        let Some(old_id) = item.get_string("id") else {
            return;
        };
        let renamed = match ensure_namespaced(old_id).as_ref() {
            "minecraft:ocean_explorer_map" => Some("minecraft:ocean_monument_map"),
            "minecraft:swamp_explorer_map" => Some("minecraft:swamp_hut_map"),
            "minecraft:trial_explorer_map" => Some("minecraft:buried_trial_chambers_map"),
            "minecraft:woodland_explorer_map" => Some("minecraft:woodland_mansion_map"),
            "minecraft:jungle_explorer_map" => Some("minecraft:jungle_pyramid_map"),
            _ => None,
        };
        if let Some(new_id) = renamed {
            item.put_string("id", new_id.to_string());
        }
    });
}
