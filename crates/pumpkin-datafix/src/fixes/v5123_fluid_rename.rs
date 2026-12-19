//! Vanilla `FluidRenameFix` (data version 5123).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext, ensure_namespaced};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    if let Some(NbtTag::List(ticks)) = nbt.child_tags.get_mut("fluid_ticks") {
        for tick in ticks {
            if let NbtTag::Compound(compound) = tick
                && let Some(NbtTag::String(id)) = compound.child_tags.get_mut("i")
            {
                let renamed = match ensure_namespaced(id).as_ref() {
                    "minecraft:flowing_water" => Some("minecraft:water"),
                    "minecraft:flowing_lava" => Some("minecraft:lava"),
                    _ => None,
                };
                if let Some(new_id) = renamed {
                    *id = new_id.into();
                }
            }
        }
    }
}
