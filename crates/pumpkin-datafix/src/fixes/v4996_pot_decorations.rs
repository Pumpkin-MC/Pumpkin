//! Vanilla `PotDecorationsComponentUnflatteningFix` (v4996) and
//! `PotDecorationsBlockEntityUnflatteningFix` (v4996.1).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{
    DataFixType, FixContext,
    fixes::util::{has_namespaced_id, visit_block_entities, visit_data_components},
};

const SIDES: [&str; 4] = ["back", "left", "right", "front"];

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    visit_data_components(fix_type, nbt, &mut |components| {
        if let Some(original) = components.child_tags.remove("minecraft:pot_decorations") {
            let fixed = unpack_list(original);
            components.put("minecraft:pot_decorations", fixed);
        }
    });

    visit_block_entities(fix_type, nbt, &mut |be| {
        if has_namespaced_id(be, "minecraft:decorated_pot") {
            let original = be
                .child_tags
                .remove("sherds")
                .unwrap_or_else(|| NbtTag::List(Vec::new()));
            be.put("sherds", unpack_list(original));
        }
    });
}

fn unpack_list(original: NbtTag) -> NbtTag {
    let NbtTag::List(items) = &original else {
        return original;
    };

    let mut result = NbtCompound::new();
    for (i, side) in SIDES.iter().enumerate() {
        let decoration_id = items
            .get(i)
            .and_then(|tag| match tag {
                NbtTag::String(s) => Some(s.as_ref()),
                _ => None,
            })
            .unwrap_or("minecraft:brick");
        if decoration_id.is_empty() {
            return original;
        }
        let mut stack = NbtCompound::new();
        stack.put_string("id", decoration_id.to_string());
        result.put_compound(side, stack);
    }

    NbtTag::Compound(result)
}
