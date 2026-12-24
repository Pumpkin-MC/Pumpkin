//! Vanilla `ClearLevelChunkHeightmapsFix` (data version 5138).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext};

const CLEARED_HEIGHTMAPS: [&str; 4] = [
    "WORLD_SURFACE",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
];

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    if let Some(NbtTag::Compound(heightmaps)) = nbt.child_tags.get_mut("Heightmaps") {
        for name in CLEARED_HEIGHTMAPS {
            heightmaps.child_tags.remove(name);
        }
    }
}
