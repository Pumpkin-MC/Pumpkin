//! Vanilla `DefaultComponentSoundRemainderFix` (data version 5125).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext, fixes::util::visit_data_components};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_data_components(fix_type, nbt, &mut fix_components);
}

fn fix_components(components: &mut NbtCompound) {
    if let Some(NbtTag::Compound(equippable)) =
        components.child_tags.get_mut("minecraft:equippable")
    {
        set_if_absent(
            equippable,
            "equip_sound",
            "minecraft:item.armor.equip_generic",
        );
        set_if_absent(equippable, "shearing_sound", "minecraft:item.shears.snip");
    }

    if let Some(NbtTag::Compound(consumable)) =
        components.child_tags.get_mut("minecraft:consumable")
    {
        set_if_absent(consumable, "sound", "minecraft:entity.generic.eat");
    }
}

fn set_if_absent(compound: &mut NbtCompound, key: &str, value: &str) {
    if !compound.has(key) {
        compound.put_string(key, value.to_string());
    }
}
