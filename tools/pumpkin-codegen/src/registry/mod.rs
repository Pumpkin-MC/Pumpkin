//! Enums of synced registries.

use crate::Generator;

pub mod banner_pattern;
pub mod cat_variant;
pub mod chat_type;
pub mod decorated_pot_pattern;
pub mod dye_color;
pub mod frog_variant;
pub mod instrument;
pub mod jukebox_song;
pub mod message_type;
pub mod mob_variant;
pub mod painting_variant;
pub mod registry_enum;
pub mod sulfur_cube_archetype;
pub mod synced_registries;
pub mod trim_material;
pub mod trim_pattern;
pub mod wolf_variant;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (banner_pattern::build, "banner_pattern.rs"),
    (mob_variant::build_cat_sound, "cat_sound_variant.rs"),
    (cat_variant::build, "cat_variant.rs"),
    (chat_type::build, "chat_type.rs"),
    (mob_variant::build_chicken_sound, "chicken_sound_variant.rs"),
    (mob_variant::build_chicken, "chicken_variant.rs"),
    (mob_variant::build_cow_sound, "cow_sound_variant.rs"),
    (mob_variant::build_cow, "cow_variant.rs"),
    (decorated_pot_pattern::build, "decorated_pot_pattern.rs"),
    (dye_color::build, "dye_color.rs"),
    (frog_variant::build, "frog_variant.rs"),
    (instrument::build, "instrument.rs"),
    (jukebox_song::build, "jukebox_song.rs"),
    (message_type::build, "message_type.rs"),
    (painting_variant::build, "painting_variant.rs"),
    (mob_variant::build_pig_sound, "pig_sound_variant.rs"),
    (mob_variant::build_pig, "pig_variant.rs"),
    (synced_registries::build, "registry.rs"),
    (trim_material::build, "trim_material.rs"),
    (trim_pattern::build, "trim_pattern.rs"),
    (mob_variant::build_wolf_sound, "wolf_sound_variant.rs"),
    (wolf_variant::build, "wolf_variant.rs"),
    (
        mob_variant::build_zombie_nautilus,
        "zombie_nautilus_variant.rs",
    ),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[(sulfur_cube_archetype::build, "sulfur_cube_archetype.rs")];
