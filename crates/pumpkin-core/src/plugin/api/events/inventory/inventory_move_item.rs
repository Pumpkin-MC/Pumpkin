use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::world::World;

/// An event that occurs when an item is moved between inventories.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryMoveItemEvent {
    pub world: Arc<World>,

    /// The source inventory position.
    pub source_pos: BlockPos,

    /// The destination inventory position.
    pub target_pos: BlockPos,

    /// The registry key of the item moved.
    pub item_id: String,

    /// The quantity of item moved.
    pub item_amount: u32,

    /// Full item stack (preserving data components) being moved.
    #[event(read_only_extension = "inventory-move-item-details")]
    pub item: Option<ItemStack>,
}

impl InventoryMoveItemEvent {
    #[must_use]
    pub const fn new(
        world: Arc<World>,
        source_pos: BlockPos,
        target_pos: BlockPos,
        item_id: String,
        item_amount: u32,
        item: Option<ItemStack>,
    ) -> Self {
        Self {
            world,
            source_pos,
            target_pos,
            item_id,
            item_amount,
            item,
            cancelled: false,
        }
    }
}
