//! Vanilla `BlockStateFieldNamesFix` (data version 5006).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext,
    fixes::util::{visit_block_entities, visit_entities},
};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type == DataFixType::Chunk
        && let Some(NbtTag::List(sections)) = nbt.child_tags.get_mut("sections")
    {
        for section in sections {
            if let NbtTag::Compound(sec) = section
                && let Some(NbtTag::Compound(block_states)) = sec.child_tags.get_mut("block_states")
                && let Some(NbtTag::List(palette)) = block_states.child_tags.get_mut("palette")
            {
                for entry in palette {
                    if let NbtTag::Compound(state) = entry {
                        rename_block_state_fields(state);
                    }
                }
            }
        }
    }

    visit_block_entities(fix_type, nbt, &mut |be| {
        if let Some(NbtTag::Compound(state)) = be.child_tags.get_mut("blockState") {
            rename_block_state_fields(state);
        }
    });

    visit_entities(fix_type, nbt, &mut |entity| {
        for key in [
            "BlockState",
            "carriedBlockState",
            "DisplayState",
            "block_state",
        ] {
            if let Some(NbtTag::Compound(state)) = entity.child_tags.get_mut(key) {
                rename_block_state_fields(state);
            }
        }
    });
}

fn rename_block_state_fields(state: &mut NbtCompound) {
    if let Some(name) = state.child_tags.remove("Name") {
        state.put("id", name);
    }
    if let Some(props) = state.child_tags.remove("Properties") {
        state.put("properties", props);
    }
}
