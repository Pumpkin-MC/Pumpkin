#![allow(
    unused,
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::cargo,
    clippy::undocumented_unsafe_blocks,
    clippy::if_then_some_else_none,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

// These modules need nothing of this crate, so changes here do not compile them again.
pub use pumpkin_data_tables::{
    attributes, banner_pattern, bedrock_biome, bedrock_creative, bedrock_jigsaw, bedrock_recipe,
    bedrock_voxel_shape, biome, carver, cat_sound_variant, cat_variant, chat_type,
    chicken_sound_variant, chicken_variant, chunk_status, chunk_view_lut, command_registry,
    configured_feature, context_provider, cow_sound_variant, cow_variant, damage,
    decorated_pot_pattern, dimension, dye_color, entity_status, entity_variant,
    environment_attribute, frog_variant, game_event, game_version, instrument, jukebox_song,
    loot_table, map_color, map_decoration, meta_data_type, noise_parameter, noise_router, packet,
    painting_variant, particle, pig_sound_variant, pig_variant, placed_feature, poi_type, registry,
    scoreboard, screen, slot_ranges, statistic, structure_metadata, structure_template, tag,
    template_pool, test_environment, test_function, test_instance, tracked_data, translation,
    trial_spawner, trim_material, trim_pattern, wolf_sound_variant, wolf_variant,
    zombie_nautilus_variant,
};
use pumpkin_data_tables::{entity_pose, message_type, sound_category, sound_enum, world_event};

pub use loot_table as chest_loot_table;

#[cfg(feature = "item")]
#[rustfmt::skip]
#[path = "generated/item.rs"]
pub mod item;

#[cfg(feature = "item")]
pub mod item_stack;

#[cfg(feature = "sound")]
pub mod sound {
    pub use crate::sound_category::*;
    pub use crate::sound_enum::*;
}

#[cfg(feature = "advancement")]
#[rustfmt::skip]
#[path = "generated/advancement.rs"]
pub mod advancement;

#[cfg(feature = "advancement")]
pub mod advancement_data;

#[cfg(feature = "advancement")]
pub use advancement::*;

#[cfg(feature = "recipes")]
#[rustfmt::skip]
#[path = "generated/recipes.rs"]
pub mod recipes;

#[cfg(feature = "data_component")]
#[rustfmt::skip]
#[path = "generated/data_component.rs"]
pub mod data_component;

#[cfg(feature = "data_component")]
pub mod data_component_impl;

#[cfg(feature = "chunk")]
pub mod chunk {
    #[cfg(feature = "biome")]
    pub use super::biome::*;
    #[cfg(feature = "chunk_status")]
    pub use super::chunk_status::ChunkStatus;
    #[cfg(feature = "noise_parameter")]
    pub use super::noise_parameter::*;
}

#[cfg(feature = "game_rules")]
#[rustfmt::skip]
#[path ="generated/game_rules.rs"]
pub mod game_rules;

#[cfg(feature = "entity_type")]
#[rustfmt::skip]
#[path = "generated/entity_type.rs"]
mod entity_type;

#[cfg(feature = "environment_attribute")]
pub use environment_attribute::*;

#[cfg(feature = "enchantment")]
#[rustfmt::skip]
#[path = "generated/enchantment.rs"]
pub mod enchantment;

#[cfg(feature = "enchantment")]
pub use enchantment::*;

#[cfg(feature = "spawn_egg")]
#[rustfmt::skip]
#[path = "generated/spawn_egg.rs"]
mod spawn_egg;

#[cfg(feature = "entity")]
pub mod entity {
    #[cfg(feature = "entity_pose")]
    pub use super::entity_pose::*;
    #[cfg(feature = "entity_status")]
    pub use super::entity_status::*;
    #[cfg(feature = "entity_type")]
    pub use super::entity_type::*;
    #[cfg(feature = "spawn_egg")]
    pub use super::spawn_egg::*;
}

#[cfg(feature = "world")]
pub mod world {
    #[cfg(feature = "message_type")]
    pub use super::message_type::*;
    #[cfg(feature = "world_event")]
    pub use super::world_event::*;
}

#[cfg(feature = "fluid")]
pub mod fluid;

#[cfg(feature = "block")]
#[rustfmt::skip]
#[path = "generated/block.rs"]
pub mod block_properties;

#[cfg(feature = "block")]
#[rustfmt::skip]
#[path = "generated/infested_blocks.rs"]
mod infested_blocks;


#[cfg(feature = "flower_pot")]
#[rustfmt::skip]
#[path = "generated/flower_pot_transformations.rs"]
pub mod flower_pot_transformations;

#[cfg(feature = "suspicious_effects")]
#[rustfmt::skip]
#[path = "generated/suspicious_effects.rs"]
pub mod suspicious_effects;

#[cfg(feature = "effect")]
#[rustfmt::skip]
#[path = "generated/effect.rs"]
pub mod effect;

#[cfg(feature = "effect")]
#[rustfmt::skip]
#[path = "generated/status_effect.rs"]
pub mod status_effect;

#[cfg(feature = "structures")]
#[rustfmt::skip]
#[path = "generated/structures.rs"]
pub mod structures;

#[cfg(feature = "structures")]
#[rustfmt::skip]
#[path = "generated/processor_list.rs"]
pub mod processor_list;

#[cfg(feature = "sulfur_cube_archetype")]
#[rustfmt::skip]
#[path = "generated/sulfur_cube_archetype.rs"]
pub mod sulfur_cube_archetype;

#[cfg(feature = "enchantment_provider")]
#[rustfmt::skip]
#[path = "generated/enchantment_provider.rs"]
pub mod enchantment_provider;

#[cfg(feature = "potion")]
#[rustfmt::skip]
#[path = "generated/potion.rs"]
pub mod potion;

#[cfg(feature = "potion_brewing")]
#[rustfmt::skip]
#[path = "generated/potion_brewing.rs"]
pub mod potion_brewing;


#[cfg(feature = "block")]
mod block_direction;
#[cfg(feature = "block")]
pub mod block_rotation;
#[cfg(feature = "block")]
pub mod block_state;
#[cfg(feature = "block")]
mod blocks;
#[cfg(feature = "block")]
pub mod speleothem;

#[cfg(feature = "block")]
pub use block_direction::{BlockDirection, FacingExt, HorizontalFacingExt};
#[cfg(feature = "block")]
pub use block_properties::{Property, PropertyKey};
#[cfg(feature = "block")]
pub use block_rotation::{Mirror, Rotation, transform_block_properties, transform_rail_shape};
#[cfg(feature = "block")]
pub use block_state::{BlockState, BlockStateId};
#[cfg(feature = "block")]
pub use blocks::{Block, BlockId, PropertyLookupError, SpawnFloorPredicate};

#[cfg(feature = "material_rule")]
#[rustfmt::skip]
#[path = "generated/material_rule.rs"]
pub mod material_rule;

#[cfg(feature = "noise_settings")]
#[rustfmt::skip]
#[path = "generated/noise_settings.rs"]
pub mod noise_settings;

#[cfg(feature = "chunk_gen_settings")]
pub use noise_settings as chunk_gen_settings;

#[cfg(feature = "villager")]
#[rustfmt::skip]
#[path = "generated/villager.rs"]
pub mod villager;

#[cfg(feature = "block_transformer")]
#[rustfmt::skip]
#[path = "generated/block_transformer.rs"]
pub mod block_transformer;

pub use pumpkin_data_tables::dispense_behavior;

#[cfg(all(test, feature = "block_transformer"))]
mod block_transformer_tests {
    use crate::Block;
    use crate::BlockDirection;
    use crate::block_transformer::HOE;

    #[test]
    fn hoe_tills_dirt_with_air_above() {
        let get_block = |_: i8, dy: i8, _: i8| if dy == 1 { &Block::AIR } else { &Block::DIRT };
        let result = HOE
            .transform(
                &Block::DIRT,
                Block::DIRT.default_state.id,
                BlockDirection::Up,
                &get_block,
            )
            .unwrap();
        assert_eq!(result.target_block.id, Block::FARMLAND.id);
    }
}
