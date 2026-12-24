//! Data that only Bedrock clients get.

use crate::Generator;

pub mod biome;
pub mod creative;
pub mod item_names;
pub mod jigsaw;
pub mod recipe;
pub mod voxel_shape;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (biome::build, "bedrock_biome.rs"),
    (creative::build, "bedrock_creative.rs"),
    (jigsaw::build, "bedrock_jigsaw.rs"),
    (recipe::build, "bedrock_recipe.rs"),
    (voxel_shape::build, "bedrock_voxel_shape.rs"),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[];
