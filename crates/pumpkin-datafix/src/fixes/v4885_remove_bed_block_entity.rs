//! Vanilla `RemoveBlockEntityTagFix` for `minecraft:bed` (data version 4885).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext,
    fixes::util::{has_namespaced_id, visit_data_components, visit_entities},
};

const BED_ID: &str = "minecraft:bed";

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type == DataFixType::Chunk
        && let Some(NbtTag::List(block_entities)) = nbt.child_tags.get_mut("block_entities")
    {
        block_entities
            .retain(|tag| !matches!(tag, NbtTag::Compound(be) if has_namespaced_id(be, BED_ID)));
    }

    visit_data_components(fix_type, nbt, &mut |components| {
        let is_bed = components
            .get_compound("minecraft:block_entity_data")
            .is_some_and(|be| has_namespaced_id(be, BED_ID));
        if is_bed {
            components.child_tags.remove("minecraft:block_entity_data");
        }
    });

    visit_entities(fix_type, nbt, &mut |entity| {
        if has_namespaced_id(entity, "minecraft:falling_block")
            && entity
                .get_compound("TileEntityData")
                .is_some_and(|be| has_namespaced_id(be, BED_ID))
        {
            entity.child_tags.remove("TileEntityData");
        }
    });
}
