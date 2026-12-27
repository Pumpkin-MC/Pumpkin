// Last verified for v2259

use crate::serial::PacketRead;
use pumpkin_macros::packet;

/// Sent by the client to sync inventory UI layout options and selected crafting tabs.
#[derive(PacketRead)]
#[packet(307)]
pub struct SSetPlayerInventoryOptions {
    // TODO: enum InventoryLeftTabIndex
    /// Selected left inventory category tab.
    #[serial(varint)]
    pub left_inventory_tab: i32,
    // TODO: enum InventoryRightTabIndex
    /// Selected right inventory category tab.
    #[serial(varint)]
    pub right_inventory_tab: i32,

    /// Whether recipe filtering (craftable only) is toggled on.
    pub filtering: bool,

    // TODO: enum InventoryLayout
    /// Layout style of the inventory grid.
    #[serial(varint)]
    pub layout_inv: i32,
    // TODO: enum InventoryLayout
    /// Layout style of the crafting section.
    #[serial(varint)]
    pub layout_craft: i32,
}
