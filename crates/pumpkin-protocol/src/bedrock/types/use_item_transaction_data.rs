use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    VarInt,
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{HandSlot, InventoryAction, MAX_INVENTORY_ACTIONS},
    },
    codec::var_uint::VarUInt,
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct UseItemTransactionData {
    #[serial(max_items = MAX_INVENTORY_ACTIONS)]
    pub actions: Vec<InventoryAction>,
    pub action_type: VarInt,
    pub trigger_type: u8,
    pub block_position: BlockPos,
    pub block_face: u8,
    pub hot_bar_slot: VarInt,
    pub hand: HandSlot,
    pub item_in_hand: NetworkItemDescriptor,
    pub player_position: Vector3<f32>,
    pub click_position: Vector3<f32>,
    pub block_runtime_id: VarUInt,
    pub client_prediction: u8,
    pub client_cooldown_state: u8,
}
