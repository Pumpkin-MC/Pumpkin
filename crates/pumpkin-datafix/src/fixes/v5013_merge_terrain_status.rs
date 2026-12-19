//! Vanilla `MergeTerrainChunkStatusFix` (data version 5013).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext, ensure_namespaced};

const OLD_INTERMEDIATE_TERRAIN_STATUSES: &[&str] = &["minecraft:noise", "minecraft:surface"];

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    let old_status = nbt.get_string("Status").map_or_else(
        || "minecraft:empty".to_string(),
        |s| ensure_namespaced(s).into_owned(),
    );
    nbt.put_string("Status", fix_status(&old_status).to_string());

    let old_target_status =
        if let Some(NbtTag::Compound(bzr)) = nbt.child_tags.get_mut("below_zero_retrogen") {
            let target = bzr.get_string("target_status").map_or_else(
                || "minecraft:empty".to_string(),
                |s| ensure_namespaced(s).into_owned(),
            );
            bzr.put_string("target_status", fix_status(&target).to_string());
            Some(target)
        } else {
            None
        };

    let status_intermediate = OLD_INTERMEDIATE_TERRAIN_STATUSES.contains(&old_status.as_str());
    let target_intermediate = old_target_status
        .as_deref()
        .is_some_and(|s| OLD_INTERMEDIATE_TERRAIN_STATUSES.contains(&s));

    if status_intermediate || target_intermediate {
        let only_below_zero = old_target_status.is_some() && !target_intermediate;
        nbt.child_tags.remove("Heightmaps");
        nbt.child_tags.remove("blending_data");

        if let Some(NbtTag::List(sections)) = nbt.child_tags.get_mut("sections") {
            for section in sections {
                if let NbtTag::Compound(sec) = section {
                    let y = sec.get_numeric_byte("Y").unwrap_or(0);
                    if y < 0 || !only_below_zero {
                        sec.child_tags.remove("block_states");
                    }
                }
            }
        }
    }
}

fn fix_status(status: &str) -> &str {
    if status == "minecraft:carvers" {
        "minecraft:terrain"
    } else if OLD_INTERMEDIATE_TERRAIN_STATUSES.contains(&status) {
        "minecraft:biomes"
    } else {
        status
    }
}
