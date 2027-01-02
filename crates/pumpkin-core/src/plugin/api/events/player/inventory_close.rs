use std::sync::Arc;

use crate::entity::player::Player;
use pumpkin_data::screen::WindowType;
use pumpkin_macros::Event;

use super::PlayerEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryCloseReason {
    Player,
    Server,
    Replacement,
    Disconnect,
}

/// Event that is triggered when a player closes an inventory.
#[derive(Event, Clone)]
pub struct InventoryCloseEvent {
    /// The player who closed the inventory.
    pub player: Arc<Player>,

    /// The window type of the inventory that was closed.
    pub window_type: Option<WindowType>,
    #[event(read_only_extension = "inventory-close-details")]
    pub view_id: u64,
    #[event(read_only_extension = "inventory-close-details")]
    pub gui_id: Option<u64>,
    #[event(read_only_extension = "inventory-close-details")]
    pub reason: InventoryCloseReason,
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
    pub fn new(
        player: &Arc<Player>,
        window_type: Option<WindowType>,
        view_id: u64,
        gui_id: Option<u64>,
        reason: InventoryCloseReason,
    ) -> Self {
        Self {
            player: Arc::clone(player),
            window_type,
            view_id,
            gui_id,
            reason,
        }
    }
}

impl PlayerEvent for InventoryCloseEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
