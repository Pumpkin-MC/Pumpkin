use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// An event that occurs when a player drags items across inventory slots.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryDragEvent {
    /// The player dragging items.
    pub player: Arc<Player>,
    #[event(read_only_extension = "inventory-drag-details")]
    pub view_id: u64,
    /// Selected raw slots at the end of a drag.
    #[event(read_only_extension = "inventory-drag-details")]
    pub raw_slots: Vec<u32>,
}

impl InventoryDragEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, view_id: u64, raw_slots: Vec<u32>) -> Self {
        Self {
            player,
            view_id,
            raw_slots,
            cancelled: false,
        }
    }
}
