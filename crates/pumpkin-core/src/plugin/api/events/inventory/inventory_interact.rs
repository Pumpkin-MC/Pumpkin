use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// Base event triggered during inventory interaction.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryInteractEvent {
    /// The player interacting with the inventory.
    pub player: Arc<Player>,
    #[event(read_only_extension = "inventory-interact-details")]
    pub view_id: u64,
    /// Native menu button ID. None for slot clicks.
    #[event(read_only_extension = "inventory-interact-details")]
    pub menu_button: Option<u32>,
}

impl InventoryInteractEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, view_id: u64, menu_button: Option<u32>) -> Self {
        Self {
            player,
            view_id,
            menu_button,
            cancelled: false,
        }
    }
}
