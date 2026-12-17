//! Vanilla `RemoveBlockTransformerComponentFix` (data version 5014).

use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext, fixes::util::visit_data_components};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_data_components(fix_type, nbt, &mut |components| {
        components.child_tags.remove("minecraft:block_transformer");
    });
}
