use std::io::{Error, Read};

use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    VarInt,
    bedrock::{network_item::NetworkItemDescriptor, types::HandSlot},
    codec::var_uint::VarUInt,
    serial::PacketRead,
};

#[derive(Debug)]
pub struct PlayerUseItemTransactionData {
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

impl PacketRead for PlayerUseItemTransactionData {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self {
            action_type: VarInt::read(reader)?,
            trigger_type: u8::read(reader)?,
            block_position: BlockPos::read(reader)?,
            block_face: u8::read(reader)?,
            hot_bar_slot: VarInt::read(reader)?,
            hand: HandSlot::read(reader)?,
            item_in_hand: NetworkItemDescriptor::read(reader)?,
            player_position: Vector3::read(reader)?,
            click_position: Vector3::read(reader)?,
            block_runtime_id: VarUInt::read(reader)?,
            client_prediction: u8::read(reader)?,
            client_cooldown_state: u8::read(reader)?,
        })
    }
}
