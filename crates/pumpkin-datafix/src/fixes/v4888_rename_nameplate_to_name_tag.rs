//! Vanilla `RenameNameplateToNameTagFix` (data version 4888).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext, ensure_namespaced,
    fixes::util::{visit_data_components, visit_entities},
};

const OLD_ATTR: &str = "minecraft:nameplate_distance";
const NEW_ATTR: &str = "minecraft:name_tag_distance";

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_entities(fix_type, nbt, &mut |entity| {
        if let Some(NbtTag::List(attributes)) = entity.child_tags.get_mut("attributes") {
            for attr in attributes {
                if let NbtTag::Compound(c) = attr {
                    rename_field(c, "id");
                }
            }
        }
    });

    visit_data_components(fix_type, nbt, &mut |components| {
        if let Some(NbtTag::List(modifiers)) = components
            .child_tags
            .get_mut("minecraft:attribute_modifiers")
        {
            for modifier in modifiers {
                if let NbtTag::Compound(c) = modifier {
                    rename_field(c, "type");
                }
            }
        }
    });
}

fn rename_field(compound: &mut NbtCompound, key: &str) {
    if let Some(NbtTag::String(val)) = compound.child_tags.get_mut(key)
        && ensure_namespaced(val) == OLD_ATTR
    {
        *val = NEW_ATTR.into();
    }
}
