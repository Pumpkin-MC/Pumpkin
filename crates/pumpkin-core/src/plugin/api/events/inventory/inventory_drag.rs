use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use std::sync::Arc;

/// How items are distributed across slots in a completed drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InventoryDragType {
    /// Left-button drag splitting the cursor stack evenly across target slots.
    Even,
    /// Right-button drag placing one item into each target slot.
    Single,
    /// Creative middle-button drag filling each target slot with a full stack.
    CreativeClone,
}

/// An event that occurs when a player drags items across multiple inventory slots.
#[cancellable]
#[derive(Event, Clone)]
pub struct InventoryDragEvent {
    /// The player dragging items.
    pub player: Arc<Player>,
    #[event(read_only_extension = "inventory-drag-details")]
    pub view_id: u64,
    #[event(read_only_extension = "inventory-drag-details")]
    pub gui_id: Option<u64>,
    #[event(read_only_extension = "inventory-drag-details")]
    pub drag_type: InventoryDragType,
    /// Selected raw slots at the end of a drag.
    #[event(read_only_extension = "inventory-drag-details")]
    pub raw_slots: Vec<u32>,
    /// Cursor stack before the drag is applied.
    #[event(read_only_extension = "inventory-drag-details")]
    pub old_cursor: Option<ItemStack>,
    /// Proposed cursor stack after the drag is applied.
    #[event(read_only_extension = "inventory-drag-details")]
    pub new_cursor: Option<ItemStack>,
    /// Proposed resulting stacks parallel to `raw_slots`.
    #[event(read_only_extension = "inventory-drag-details")]
    pub new_items: Vec<ItemStack>,
}

impl InventoryDragEvent {
    #[expect(clippy::too_many_arguments)]
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        view_id: u64,
        gui_id: Option<u64>,
        drag_type: InventoryDragType,
        raw_slots: Vec<u32>,
        old_cursor: Option<ItemStack>,
        new_cursor: Option<ItemStack>,
        new_items: Vec<ItemStack>,
    ) -> Self {
        Self {
            player,
            view_id,
            gui_id,
            drag_type,
            raw_slots,
            old_cursor,
            new_cursor,
            new_items,
            cancelled: false,
        }
    }
}
