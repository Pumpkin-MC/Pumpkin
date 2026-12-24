//! Entity types and what belongs to an entity.

use crate::Generator;

pub mod attributes;
pub mod damage_type;
pub mod entity_status;
pub mod entity_type;
pub mod entity_variant;
pub mod meta_data_type;
pub mod tracked_data;
pub mod trial_spawner;
pub mod villager;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[
    (attributes::build, "attributes.rs"),
    (damage_type::build, "damage_type.rs"),
    (entity_status::build, "entity_status.rs"),
    (entity_variant::build, "entity_variant.rs"),
    (meta_data_type::build, "meta_data_type.rs"),
    (tracked_data::build, "tracked_data.rs"),
    (trial_spawner::build, "trial_spawner.rs"),
];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[
    (entity_type::build, "entity_type.rs"),
    (villager::build, "villager.rs"),
];
