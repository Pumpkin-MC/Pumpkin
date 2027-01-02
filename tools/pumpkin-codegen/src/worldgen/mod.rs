//! Data for the world generation.

use crate::Generator;

pub mod structure_metadata;
pub mod structure_nbt;
pub mod structure_template;

pub const GENERATORS: &[Generator] = &[
    (structure_metadata::build, "structure_metadata.rs"),
    (structure_template::build, "structure_template.rs"),
];
