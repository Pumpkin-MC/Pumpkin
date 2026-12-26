//! Vanilla `SignsOpFlagFix` (data version 5002).

use pumpkin_nbt::compound::NbtCompound;

use crate::{
    DataFixType, FixContext,
    fixes::util::{has_namespaced_id, visit_block_entities},
};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_block_entities(fix_type, nbt, &mut |be| {
        if has_namespaced_id(be, "minecraft:sign")
            || has_namespaced_id(be, "minecraft:hanging_sign")
        {
            be.put_bool("allow_op_features", true);
        }
    });
}
