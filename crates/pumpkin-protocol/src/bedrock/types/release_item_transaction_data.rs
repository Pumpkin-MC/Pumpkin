use pumpkin_util::math::vector3::Vector3;

use crate::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{HandSlot, InventoryAction, MAX_INVENTORY_ACTIONS},
    },
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct ReleaseItemTransactionData {
    #[serial(max_items = MAX_INVENTORY_ACTIONS)]
    pub actions: Vec<InventoryAction>,
    #[serial(varint)]
    pub action_type: i32,
    #[serial(varint)]
    pub hot_bar_slot: i32,
    pub item_in_hand: NetworkItemDescriptor,
    pub head_position: Vector3<f32>,
    pub hand: HandSlot,
}
