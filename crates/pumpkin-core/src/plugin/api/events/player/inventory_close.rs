use std::sync::Arc;

use crate::entity::player::Player;
use pumpkin_data::screen::WindowType;
use pumpkin_macros::Event;
use pumpkin_util::math::position::BlockPos;

use super::PlayerEvent;

/// Event that is triggered when a player closes an inventory.
#[derive(Event, Clone)]
pub struct InventoryCloseEvent {
    /// The player who closed the inventory.
    pub player: Arc<Player>,

    /// The window type of the inventory that was closed.
    pub window_type: Option<WindowType>,

    /// The ID of the plugin GUI that was closed, if it was one.
    pub gui_id: Option<u64>,

    /// The position of the block whose container was closed, if any.
    pub block_pos: Option<BlockPos>,
}

impl InventoryCloseEvent {
    /// Creates a new instance of `InventoryCloseEvent`.
    ///
    /// # Arguments
    ///
    /// - `player`: A reference-counted pointer to the player who triggered the event.
    /// - `window_type`: The window type of the inventory.
    ///
    /// # Returns
    ///
    /// A new `InventoryCloseEvent` instance with the specified data.
    pub fn new(player: &Arc<Player>, window_type: Option<WindowType>) -> Self {
        Self {
            player: Arc::clone(player),
            window_type,
            gui_id: player.open_plugin_gui_id(),
            block_pos: player.open_container_pos.load(),
        }
    }
}

impl PlayerEvent for InventoryCloseEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
