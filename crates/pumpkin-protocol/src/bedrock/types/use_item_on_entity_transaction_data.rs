use pumpkin_util::math::vector3::Vector3;

use crate::{
    VarInt,
    bedrock::{
        network_item::NetworkItemDescriptor,
        types::{HandSlot, InventoryAction, MAX_INVENTORY_ACTIONS},
    },
    codec::var_ulong::VarULong,
    serial::PacketRead,
};

#[derive(Debug, PacketRead)]
pub struct UseItemOnEntityTransactionData {
    #[serial(max_items = MAX_INVENTORY_ACTIONS)]
    pub actions: Vec<InventoryAction>,
    pub target_entity_runtime_id: VarULong,
    pub action_type: VarInt,
    pub hot_bar_slot: VarInt,
    pub hand: HandSlot,
    pub item_in_hand: NetworkItemDescriptor,
    pub player_position: Vector3<f32>,
    pub click_position: Vector3<f32>,
}
