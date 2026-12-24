//! Packet ids and versions.

use crate::Generator;

pub mod command_registry;
pub mod game_version;
pub mod packet;
pub mod version;

pub const GENERATORS: &[Generator] = &[
    (command_registry::build, "command_registry.rs"),
    (game_version::build, "game_version.rs"),
    (packet::build, "packet.rs"),
];
