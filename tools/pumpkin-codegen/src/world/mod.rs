//! Everything else a world needs.

use crate::Generator;

pub mod advancement;
pub mod chunk_view_lut;
pub mod game_event;
pub mod game_rules;
pub mod loot_table;
pub mod map_color;
pub mod map_decoration;
pub mod particle;
pub mod plain_enums;
pub mod slot_ranges;
pub mod sound;
pub mod sound_category;
pub mod statistic;
pub mod tag;
pub mod test_instance;
pub mod translations;
pub mod world_event;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (chunk_view_lut::build, "chunk_view_lut.rs"),
    (plain_enums::build_entity_pose, "entity_pose.rs"),
    (game_event::build, "game_event.rs"),
    (loot_table::build, "loot_table.rs"),
    (map_color::build, "map_color.rs"),
    (map_decoration::build, "map_decoration.rs"),
    (particle::build, "particle.rs"),
    (plain_enums::build_scoreboard_slot, "scoreboard_slot.rs"),
    (plain_enums::build_screen, "screen.rs"),
    (slot_ranges::build, "slot_ranges.rs"),
    (sound::build, "sound.rs"),
    (sound_category::build, "sound_category.rs"),
    (statistic::build, "statistic.rs"),
    (tag::build, "tag.rs"),
    (test_instance::build_environment, "test_environment.rs"),
    (test_instance::build_function, "test_function.rs"),
    (test_instance::build, "test_instance.rs"),
    (translations::build, "translation.rs"),
    (world_event::build, "world_event.rs"),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[
    (advancement::build, "advancement.rs"),
    (game_rules::build, "game_rules.rs"),
];
