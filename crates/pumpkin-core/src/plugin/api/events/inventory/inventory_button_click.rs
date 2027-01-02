use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// Fired when a Java player clicks a container button (e.g. plugin GUI button packet,
/// enchantment option, lectern page/take, loom pattern, or stonecutter recipe).
#[cancellable]
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct InventoryButtonClickEvent {
    pub player: Arc<Player>,
    pub view_id: u64,
    pub gui_id: Option<u64>,
    pub button_id: u32,
}

impl InventoryButtonClickEvent {
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        view_id: u64,
        gui_id: Option<u64>,
        button_id: u32,
    ) -> Self {
        Self {
            player,
            view_id,
            gui_id,
            button_id,
            cancelled: false,
        }
    }
}
