use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// An event that occurs when a player interacts with an inventory.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryInteractEvent {
    /// The player interacting with the inventory.
    pub player: Arc<Player>,
    #[event(read_only_extension = "inventory-interact-details")]
    pub view_id: u64,
    #[event(read_only_extension = "inventory-interact-details")]
    pub gui_id: Option<u64>,
}

impl InventoryInteractEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, view_id: u64, gui_id: Option<u64>) -> Self {
        Self {
            player,
            view_id,
            gui_id,
            cancelled: false,
        }
    }
}
