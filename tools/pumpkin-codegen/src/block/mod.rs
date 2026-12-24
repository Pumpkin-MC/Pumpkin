//! Blocks, block states and fluids.

use crate::Generator;

pub mod bitsets;
pub mod block_transformer;
pub mod blocks;
pub mod flower_pot_transformations;
pub mod fluid;
pub mod infested_blocks;
pub mod poi_type;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (blocks::build_ids, "block_ids.rs"),
    (blocks::build_tables, "block_tables.rs"),
    (poi_type::build, "poi_type.rs"),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[
    (blocks::build, "block.rs"),
    (block_transformer::build, "block_transformer.rs"),
    (
        flower_pot_transformations::build,
        "flower_pot_transformations.rs",
    ),
    (fluid::build, "fluid.rs"),
    (infested_blocks::build, "infested_blocks.rs"),
];
