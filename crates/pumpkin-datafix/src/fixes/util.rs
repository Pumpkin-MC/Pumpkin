use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, ensure_namespaced};

/// Returns the translation key when `tag` is a single-entry compound `{"translate": "<key>"}`.
/// Mirrors vanilla `ExtraDataFixUtils.getPlainTranslationKey`.
pub fn get_plain_translation_key(tag: &NbtTag) -> Option<&str> {
    let NbtTag::Compound(compound) = tag else {
        return None;
    };
    if compound.child_tags.len() != 1 {
        return None;
    }
    compound.get_string("translate")
}

/// Visits every block entity compound reachable from `nbt` according to `fix_type`.
pub fn visit_block_entities(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    f: &mut impl FnMut(&mut NbtCompound),
) {
    match fix_type {
        DataFixType::BlockEntity => f(nbt),
        DataFixType::Chunk => {
            if let Some(NbtTag::List(block_entities)) = nbt.child_tags.get_mut("block_entities") {
                for be in block_entities {
                    if let NbtTag::Compound(compound) = be {
                        f(compound);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Visits every item stack compound reachable from `nbt` (including nested containers,
/// block entities, entities, passengers, and player inventories).
pub fn visit_item_stacks(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    f: &mut impl FnMut(&mut NbtCompound),
) {
    match fix_type {
        DataFixType::ItemStack => visit_item_stack(nbt, f),
        DataFixType::BlockEntity => visit_block_entity_items(nbt, f),
        DataFixType::Chunk => {
            if let Some(NbtTag::List(block_entities)) = nbt.child_tags.get_mut("block_entities") {
                for be in block_entities {
                    if let NbtTag::Compound(compound) = be {
                        visit_block_entity_items(compound, f);
                    }
                }
            }
        }
        DataFixType::EntityChunk => {
            if let Some(NbtTag::List(entities)) = nbt.child_tags.get_mut("Entities") {
                for entity in entities {
                    if let NbtTag::Compound(compound) = entity {
                        visit_entity_items(compound, f);
                    }
                }
            }
        }
        DataFixType::Player => visit_entity_items(nbt, f),
        DataFixType::Level | DataFixType::DataComponents | DataFixType::SavedData => {}
    }
}

/// Visits every item data components compound reachable from `nbt`.
pub fn visit_data_components(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    f: &mut impl FnMut(&mut NbtCompound),
) {
    if fix_type == DataFixType::DataComponents {
        f(nbt);
        return;
    }
    visit_item_stacks(fix_type, nbt, &mut |item| {
        if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components") {
            f(components);
        }
    });
}

/// Visits every entity compound reachable from `nbt` (including passengers).
pub fn visit_entities(
    fix_type: DataFixType,
    nbt: &mut NbtCompound,
    f: &mut impl FnMut(&mut NbtCompound),
) {
    match fix_type {
        DataFixType::EntityChunk => {
            if let Some(NbtTag::List(entities)) = nbt.child_tags.get_mut("Entities") {
                for entity in entities {
                    if let NbtTag::Compound(compound) = entity {
                        visit_entity_recursive(compound, f);
                    }
                }
            }
        }
        DataFixType::Player => visit_entity_recursive(nbt, f),
        _ => {}
    }
}

fn visit_entity_recursive(entity: &mut NbtCompound, f: &mut impl FnMut(&mut NbtCompound)) {
    f(entity);
    if let Some(NbtTag::List(passengers)) = entity.child_tags.get_mut("Passengers") {
        for passenger in passengers {
            if let NbtTag::Compound(c) = passenger {
                visit_entity_recursive(c, f);
            }
        }
    }
}

fn visit_item_stack(item: &mut NbtCompound, f: &mut impl FnMut(&mut NbtCompound)) {
    f(item);
    if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components") {
        for nested_list in [
            "minecraft:container",
            "minecraft:bundle_contents",
            "minecraft:charged_projectiles",
        ] {
            if let Some(NbtTag::List(entries)) = components.child_tags.get_mut(nested_list) {
                for entry in entries {
                    if let NbtTag::Compound(c) = entry {
                        if let Some(NbtTag::Compound(inner)) = c.child_tags.get_mut("item") {
                            visit_item_stack(inner, f);
                        } else {
                            visit_item_stack(c, f);
                        }
                    }
                }
            }
        }
        if let Some(NbtTag::Compound(pot)) =
            components.child_tags.get_mut("minecraft:pot_decorations")
        {
            for side in ["back", "left", "right", "front"] {
                if let Some(NbtTag::Compound(sherd)) = pot.child_tags.get_mut(side) {
                    visit_item_stack(sherd, f);
                }
            }
        }
    }
}

fn visit_block_entity_items(be: &mut NbtCompound, f: &mut impl FnMut(&mut NbtCompound)) {
    if let Some(NbtTag::List(items)) = be.child_tags.get_mut("Items") {
        for item in items {
            if let NbtTag::Compound(c) = item {
                visit_item_stack(c, f);
            }
        }
    }
    for single_item in ["item", "RecordItem", "Book"] {
        if let Some(NbtTag::Compound(c)) = be.child_tags.get_mut(single_item) {
            visit_item_stack(c, f);
        }
    }
    if let Some(NbtTag::Compound(sherds)) = be.child_tags.get_mut("sherds") {
        for side in ["back", "left", "right", "front"] {
            if let Some(NbtTag::Compound(sherd)) = sherds.child_tags.get_mut(side) {
                visit_item_stack(sherd, f);
            }
        }
    }
}

fn visit_entity_items(entity: &mut NbtCompound, f: &mut impl FnMut(&mut NbtCompound)) {
    for list_key in ["Inventory", "EnderItems", "Items"] {
        if let Some(NbtTag::List(items)) = entity.child_tags.get_mut(list_key) {
            for item in items {
                if let NbtTag::Compound(c) = item {
                    visit_item_stack(c, f);
                }
            }
        }
    }
    if let Some(NbtTag::Compound(equipment)) = entity.child_tags.get_mut("equipment") {
        for tag in equipment.child_tags.values_mut() {
            if let NbtTag::Compound(c) = tag {
                visit_item_stack(c, f);
            }
        }
    }
    for single_item in ["Item", "item", "SaddleItem", "DecorItem", "body_armor_item"] {
        if let Some(NbtTag::Compound(c)) = entity.child_tags.get_mut(single_item) {
            visit_item_stack(c, f);
        }
    }
    if let Some(NbtTag::List(passengers)) = entity.child_tags.get_mut("Passengers") {
        for passenger in passengers {
            if let NbtTag::Compound(c) = passenger {
                visit_entity_items(c, f);
            }
        }
    }
}

/// Checks whether a block entity or entity compound has the given namespaced `"id"`.
pub fn has_namespaced_id(compound: &NbtCompound, expected: &str) -> bool {
    compound
        .get_string("id")
        .is_some_and(|id| ensure_namespaced(id) == expected)
}
