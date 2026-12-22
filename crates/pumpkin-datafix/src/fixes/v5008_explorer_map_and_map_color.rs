//! Vanilla `ExplorerMapItemFix` and `RemoveDataComponentFix("minecraft:map_color")` (v5008).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext, ensure_namespaced,
    fixes::util::{get_plain_translation_key, visit_data_components, visit_item_stacks},
};

fn map_decoration_to_item(decoration_type: &str) -> Option<(&'static str, &'static str)> {
    match decoration_type {
        "minecraft:mansion" => Some(("minecraft:woodland_explorer_map", "filled_map.mansion")),
        "minecraft:monument" => Some(("minecraft:ocean_explorer_map", "filled_map.monument")),
        "minecraft:trial_chambers" => {
            Some(("minecraft:trial_explorer_map", "filled_map.trial_chambers"))
        }
        "minecraft:jungle_temple" => Some((
            "minecraft:jungle_explorer_map",
            "filled_map.explorer_jungle",
        )),
        "minecraft:swamp_hut" => {
            Some(("minecraft:swamp_explorer_map", "filled_map.explorer_swamp"))
        }
        "minecraft:village_desert" => {
            Some(("minecraft:desert_village_map", "filled_map.village_desert"))
        }
        "minecraft:village_plains" => {
            Some(("minecraft:plains_village_map", "filled_map.village_plains"))
        }
        "minecraft:village_savanna" => Some((
            "minecraft:savanna_village_map",
            "filled_map.village_savanna",
        )),
        "minecraft:village_snowy" => {
            Some(("minecraft:snowy_village_map", "filled_map.village_snowy"))
        }
        "minecraft:village_taiga" => {
            Some(("minecraft:taiga_village_map", "filled_map.village_taiga"))
        }
        "minecraft:red_x" => Some((
            "minecraft:buried_treasure_map",
            "filled_map.buried_treasure",
        )),
        _ => None,
    }
}

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_item_stacks(fix_type, nbt, &mut fix_explorer_map);
    visit_data_components(fix_type, nbt, &mut |components| {
        components.child_tags.remove("minecraft:map_color");
        components.child_tags.remove("!minecraft:map_color");
    });
}

fn fix_explorer_map(item: &mut NbtCompound) {
    let is_filled_map = item
        .get_string("id")
        .is_some_and(|id| ensure_namespaced(id) == "minecraft:filled_map");
    if !is_filled_map {
        return;
    }

    let Some((new_item_id, legacy_name_key)) = item
        .get_compound("components")
        .and_then(|c| c.get_compound("minecraft:map_decorations"))
        .and_then(|d| d.get_compound("+"))
        .and_then(|plus| plus.get_string("type"))
        .and_then(|t| map_decoration_to_item(ensure_namespaced(t).as_ref()))
    else {
        return;
    };

    item.put_string("id", new_item_id.to_string());
    if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components")
        && components
            .get("minecraft:item_name")
            .and_then(get_plain_translation_key)
            .is_some_and(|k| k == legacy_name_key)
    {
        components.child_tags.remove("minecraft:item_name");
    }
}
