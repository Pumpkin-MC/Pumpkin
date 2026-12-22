//! Vanilla `BlendingDataFix` (data version 5122).

use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext, ensure_namespaced};

const STATUSES_TO_SKIP_BLENDING: &[&str] = &[
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
];

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    nbt.child_tags.remove("blending_data");

    if ctx.dimension != Some("minecraft:overworld") {
        return;
    }

    let Some(raw_status) = nbt.get_string("status") else {
        return;
    };
    let status = ensure_namespaced(raw_status);

    if !STATUSES_TO_SKIP_BLENDING.contains(&status.as_ref()) {
        set_blending_data(nbt, 384, -64);
    } else if let Some(retrogen) = nbt.get_compound("retrogen") {
        let target_status = retrogen.get_string("target_status").map_or_else(
            || "minecraft:empty".to_string(),
            |s| ensure_namespaced(s).into_owned(),
        );
        if !STATUSES_TO_SKIP_BLENDING.contains(&target_status.as_str()) {
            let has_below_zero_retrogen = retrogen
                .get_bool("has_below_zero_retrogen")
                .unwrap_or(false);
            if has_below_zero_retrogen {
                set_blending_data(nbt, 256, 0);
            } else {
                set_blending_data(nbt, 384, -64);
            }
        }
    }
}

fn set_blending_data(nbt: &mut NbtCompound, height: i32, min_y: i32) {
    let mut blending = NbtCompound::new();
    blending.put_int("min_section", min_y >> 4);
    blending.put_int("max_section", (min_y + height) >> 4);
    nbt.put_compound("blending_data", blending);
}
