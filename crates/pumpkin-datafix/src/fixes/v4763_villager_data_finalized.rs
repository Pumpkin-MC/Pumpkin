//! Vanilla `VillagerSetVillagerDataFinalized` and `ZombieVillagerSetVillagerDataFinalized` (v4763).

use pumpkin_nbt::compound::NbtCompound;

use crate::{
    DataFixType, FixContext,
    fixes::util::{has_namespaced_id, visit_entities},
};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_entities(fix_type, nbt, &mut |entity| {
        if has_namespaced_id(entity, "minecraft:villager")
            || has_namespaced_id(entity, "minecraft:zombie_villager")
        {
            entity.put_bool("VillagerDataFinalized", true);
        }
    });
}
