use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{HandSlot, InventoryAction, MAX_INVENTORY_ACTIONS},
    },
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct UseItemTransactionData {
    #[serial(max_items = MAX_INVENTORY_ACTIONS)]
    pub actions: Vec<InventoryAction>,
    #[serial(varint)]
    pub action_type: i32,
    pub trigger_type: u8,
    pub block_position: BlockPos,
    pub block_face: u8,
    #[serial(varint)]
    pub hot_bar_slot: i32,
    pub hand: HandSlot,
    pub item_in_hand: NetworkItemDescriptor,
    pub player_position: Vector3<f32>,
    pub click_position: Vector3<f32>,
    #[serial(varint)]
    pub block_runtime_id: u32,
    pub client_prediction: u8,
    pub client_cooldown_state: u8,
}
