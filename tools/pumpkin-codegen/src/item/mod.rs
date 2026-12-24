//! Items and everything that applies to them.

use crate::Generator;

pub mod data_component;
pub mod dispense_behavior;
pub mod effect;
pub mod enchantment_provider;
pub mod enchantments;
pub mod items;
pub mod potion;
pub mod potion_brewing;
pub mod recipes;
pub mod spawn_egg;
pub mod suspicious_effects;

/// Written to `pumpkin-data-tables`.
pub const TABLES: &[Generator] = &[(dispense_behavior::build, "dispense_behavior.rs")];

/// Written to `pumpkin-data`.
pub const DATA: &[Generator] = &[
    (spawn_egg::build, "spawn_egg.rs"),
    (data_component::build, "data_component.rs"),
    (effect::build, "effect.rs"),
    (enchantments::build, "enchantment.rs"),
    (enchantment_provider::build, "enchantment_provider.rs"),
    (items::build, "item.rs"),
    (potion::build, "potion.rs"),
    (potion_brewing::build, "potion_brewing.rs"),
    (recipes::build, "recipes.rs"),
    (suspicious_effects::build, "suspicious_effects.rs"),
];
