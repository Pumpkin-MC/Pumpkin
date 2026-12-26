//! Vanilla `UnfilledBuriedTreasureMapFix` (data version 5016).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext, ensure_namespaced,
    fixes::util::{get_plain_translation_key, visit_item_stacks},
};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_item_stacks(fix_type, nbt, &mut |item| {
        let is_unfilled_map = item
            .get_string("id")
            .is_some_and(|id| ensure_namespaced(id) == "minecraft:map");
        if !is_unfilled_map {
            return;
        }
        if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components")
            && components
                .get("minecraft:item_name")
                .and_then(get_plain_translation_key)
                .is_some_and(|k| k == "filled_map.buried_treasure")
            && let Some(NbtTag::Compound(item_name)) =
                components.child_tags.get_mut("minecraft:item_name")
        {
            item_name.put_string(
                "translate",
                "item.minecraft.buried_treasure_map".to_string(),
            );
        }
    });
}
