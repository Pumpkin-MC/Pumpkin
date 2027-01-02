use std::sync::Arc;

use pumpkin_data::screen::WindowType;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::{entity::player::Player, world::World};

/// An event that occurs when a player opens an inventory.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryOpenEvent {
    /// The world in which the inventory is being opened.
    pub world: Arc<World>,

    /// The player opening the inventory.
    pub player: Arc<Player>,

    /// The block position of the container being opened, if applicable.
    pub block_pos: Option<BlockPos>,

    /// The screen/window type being opened, if applicable.
    pub window_type: Option<WindowType>,
    #[event(read_only_extension = "inventory-open-details")]
    pub view_id: u64,
    #[event(read_only_extension = "inventory-open-details")]
    pub gui_id: Option<u64>,
}

impl InventoryOpenEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        player: Arc<Player>,
        block_pos: Option<BlockPos>,
        window_type: Option<WindowType>,
        view_id: u64,
        gui_id: Option<u64>,
    ) -> Self {
        Self {
            world,
            player,
            block_pos,
            window_type,
            view_id,
            gui_id,
            cancelled: false,
        }
    }
}
