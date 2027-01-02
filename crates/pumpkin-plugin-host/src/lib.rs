//! Host side of the plugin API. `pumpkin-api-compiler` reads the `#[api]` declarations in
//! this crate to generate the public WIT, the Wasm host bindings and the SDK.
use pumpkin_core::server::Server;
use std::sync::Arc;

pub mod advancement;
pub mod block_entity;
pub mod boss_bar;
pub mod chat;
pub mod command;
mod command_args;
pub mod common;
pub mod context;
pub mod datapack;
pub mod display;
pub mod enchantments;
pub mod entity;
pub mod event_types;
pub mod forms;
pub mod gametest;
pub mod gui;
pub mod i18n;
pub mod inventory;
pub mod ipc;
pub mod item_stack;
pub mod java_dialogs;
pub mod logging;
pub mod permission;
pub mod player;
pub mod recipe;
pub mod scheduler;
pub mod scoreboard;
pub mod server;
pub mod status_effect;
pub mod text;
pub mod uuid;
pub mod world;
pub mod world_blocks;
pub mod world_bulk;
pub mod world_chunks;
pub mod world_living;
pub mod world_mob;

/// Failure to access the host traps the call. Guest-visible errors stay inside the result.
pub type HostResult<T, E = &'static str> = Result<T, E>;

pub struct HostContext<'a> {
    pub chunk_tickets: &'a world_bulk::ChunkTickets,
    pub server: Option<&'a Arc<Server>>,
    pub name: Option<&'a str>,
    pub plugin_context: Option<&'a std::sync::Weak<pumpkin_core::plugin::Context>>,
    pub commands: Option<std::sync::Weak<dyn command::CommandCallbacks>>,
    pub task_owner: Option<std::sync::Weak<dyn scheduler::TaskOwner>>,
    pub goal_callbacks: Option<std::sync::Weak<dyn world_mob::GoalCallbacks>>,
    pub generators: Option<std::sync::Weak<dyn world::GeneratorBackend>>,
    pub cache_dir: Option<&'a std::path::Path>,
    pub permissions: &'a [String],
}

impl<'a> HostContext<'a> {
    pub fn require_server(&self) -> HostResult<&'a Arc<Server>> {
        self.server.ok_or("Server not available")
    }
}
