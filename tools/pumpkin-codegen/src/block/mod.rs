//! Blocks, block states and fluids.

use crate::Generator;

pub mod bitsets;
pub mod block_transformer;
pub mod blocks;
pub mod flower_pot_transformations;
pub mod fluid;
pub mod infested_blocks;
pub mod poi_type;

pub const GENERATORS: &[Generator] = &[
    (blocks::build, "block.rs"),
    (block_transformer::build, "block_transformer.rs"),
    (
        flower_pot_transformations::build,
        "flower_pot_transformations.rs",
    ),
    (fluid::build, "fluid.rs"),
    (infested_blocks::build, "infested_blocks.rs"),
    (poi_type::build, "poi_type.rs"),
];
