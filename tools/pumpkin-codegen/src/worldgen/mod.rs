//! World generation: biomes, noise, features and structures.

use crate::Generator;

pub mod biome;
pub mod carver;
pub mod chunk_status;
pub mod configured_feature;
pub mod context_provider;
pub mod dimension;
pub mod environment_attribute;
pub mod material_rule;
pub mod noise_parameter;
pub mod noise_router;
pub mod noise_settings;
pub mod placed_feature;
pub mod processor_list;
pub mod providers;
pub mod structure_metadata;
pub mod structure_nbt;
pub mod structure_template;
pub mod structures;
pub mod template_pool;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (biome::build, "biome.rs"),
    (carver::build, "carver.rs"),
    (chunk_status::build, "chunk_status.rs"),
    (configured_feature::build_enum, "configured_feature.rs"),
    (context_provider::build, "context_provider.rs"),
    (dimension::build, "dimension.rs"),
    (environment_attribute::build, "environment_attribute.rs"),
    (noise_parameter::build, "noise_parameter.rs"),
    (noise_router::build, "noise_router.rs"),
    (placed_feature::build_enum, "placed_feature.rs"),
    (structure_metadata::build, "structure_metadata.rs"),
    (structure_template::build, "structure_template.rs"),
    (template_pool::build, "template_pool.rs"),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[
    (
        configured_feature::build,
        "configured_features_generated.rs",
    ),
    (material_rule::build, "material_rule.rs"),
    (noise_settings::build, "noise_settings.rs"),
    (placed_feature::build, "placed_features_generated.rs"),
    (processor_list::build, "processor_list.rs"),
    (structures::build, "structures.rs"),
];
