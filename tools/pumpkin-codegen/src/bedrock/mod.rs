//! Data that only Bedrock clients get.

use crate::Generator;

pub mod biome;
pub mod creative;
pub mod jigsaw;
pub mod recipe;
pub mod voxel_shape;

pub const GENERATORS: &[Generator] = &[
    (biome::build, "bedrock_biome.rs"),
    (creative::build, "bedrock_creative.rs"),
    (jigsaw::build, "bedrock_jigsaw.rs"),
    (recipe::build, "bedrock_recipe.rs"),
    (voxel_shape::build, "bedrock_voxel_shape.rs"),
];
