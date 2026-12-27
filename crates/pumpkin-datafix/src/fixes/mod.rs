use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext};

mod util;
mod v4763_villager_data_finalized;
mod v4766_day_time_to_clock;
mod v4771_level_dat_difficulty;
mod v4885_remove_bed_block_entity;
mod v4888_rename_nameplate_to_name_tag;
mod v4996_pot_decorations;
mod v5002_signs_op_flag;
mod v5006_block_state_field_names;
mod v5007_swing_animation_split;
mod v5008_explorer_map_and_map_color;
mod v5009_blending_data_heights;
mod v5012_rename_explorer_maps;
mod v5013_merge_terrain_status;
mod v5014_remove_block_transformer;
mod v5016_unfilled_buried_treasure_map;
mod v5116_move_noise_biomes;
mod v5122_blending_data;
mod v5123_fluid_rename;
mod v5125_default_component_sound_remainder;
mod v5138_clear_level_chunk_heightmaps;

pub struct DataFixEntry {
    pub version: i32,
    pub apply: fn(DataFixType, &mut NbtCompound, &FixContext<'_>),
}

/// Registered vanilla data fixers in strictly ascending data version order
/// (starting after 1.21.11 / data version 4671).
pub const FIXES: &[DataFixEntry] = &[
    DataFixEntry {
        version: 4763,
        apply: v4763_villager_data_finalized::apply,
    },
    DataFixEntry {
        version: 4766,
        apply: v4766_day_time_to_clock::apply,
    },
    DataFixEntry {
        version: 4771,
        apply: v4771_level_dat_difficulty::apply,
    },
    DataFixEntry {
        version: 4885,
        apply: v4885_remove_bed_block_entity::apply,
    },
    DataFixEntry {
        version: 4888,
        apply: v4888_rename_nameplate_to_name_tag::apply,
    },
    DataFixEntry {
        version: 4996,
        apply: v4996_pot_decorations::apply,
    },
    DataFixEntry {
        version: 5002,
        apply: v5002_signs_op_flag::apply,
    },
    DataFixEntry {
        version: 5006,
        apply: v5006_block_state_field_names::apply,
    },
    DataFixEntry {
        version: 5007,
        apply: v5007_swing_animation_split::apply,
    },
    DataFixEntry {
        version: 5008,
        apply: v5008_explorer_map_and_map_color::apply,
    },
    DataFixEntry {
        version: 5009,
        apply: v5009_blending_data_heights::apply,
    },
    DataFixEntry {
        version: 5012,
        apply: v5012_rename_explorer_maps::apply,
    },
    DataFixEntry {
        version: 5013,
        apply: v5013_merge_terrain_status::apply,
    },
    DataFixEntry {
        version: 5014,
        apply: v5014_remove_block_transformer::apply,
    },
    DataFixEntry {
        version: 5016,
        apply: v5016_unfilled_buried_treasure_map::apply,
    },
    DataFixEntry {
        version: 5116,
        apply: v5116_move_noise_biomes::apply,
    },
    DataFixEntry {
        version: 5122,
        apply: v5122_blending_data::apply,
    },
    DataFixEntry {
        version: 5123,
        apply: v5123_fluid_rename::apply,
    },
    DataFixEntry {
        version: 5125,
        apply: v5125_default_component_sound_remainder::apply,
    },
    DataFixEntry {
        version: 5138,
        apply: v5138_clear_level_chunk_heightmaps::apply,
    },
];
