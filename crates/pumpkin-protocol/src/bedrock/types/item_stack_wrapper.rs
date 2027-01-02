use std::io::{Error, Read, Write};
use std::num::NonZero;

use pumpkin_data::item::BedrockItem;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::Nbt;

use super::{
    item_stack_header::{ItemStackHeader, bedrock_mapping},
    item_user_data::{parse_user_data, read_user_data, write_user_data},
};
use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};

/// Wrapped network item stack including its network ID for slot tracking.
#[derive(Default, Clone, Debug)]
pub struct ItemStackWrapper {
    /// Item runtime ID.
    pub id: i16,
    /// Stack count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarInt,
    /// Item NBT data.
    pub nbt_data: Nbt,
    /// Allowed block placement filter.
    pub place_on_blocks: Vec<String>,
    /// Allowed block destruction filter.
    pub destroy_blocks: Vec<String>,
    /// Shield blocking tick counter.
    pub shield_blocking_tick: i64,
    /// Server-assigned unique network stack ID, if present.
    pub net_id: Option<NonZero<i32>>,
}

impl PacketWrite for ItemStackWrapper {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        ItemStackHeader {
            id: self.id,
            stack_size: self.stack_size,
            aux_value: self.aux_value,
            net_id: self.net_id,
            block_runtime_id: VarUInt(self.block_runtime_id.0 as u32),
        }
        .write(writer)?;
        write_user_data(
            writer,
            i32::from(self.id),
            &self.nbt_data,
            &self.place_on_blocks,
            &self.destroy_blocks,
            self.shield_blocking_tick,
        )
    }
}

impl PacketRead for ItemStackWrapper {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let header = ItemStackHeader::read(reader)?;
        let (nbt_data, place_on_blocks, destroy_blocks, shield_blocking_tick) = parse_user_data(
            &read_user_data(reader)?,
            header.id == BedrockItem::SHIELD.id,
        )?;

        Ok(Self {
            id: header.id,
            stack_size: header.stack_size,
            aux_value: header.aux_value,
            block_runtime_id: VarInt(header.block_runtime_id.0 as i32),
            nbt_data,
            place_on_blocks,
            destroy_blocks,
            shield_blocking_tick,
            net_id: header.net_id,
        })
    }
}

impl From<&ItemStack> for ItemStackWrapper {
    fn from(stack: &ItemStack) -> Self {
        bedrock_mapping(stack).map_or_else(Self::default, |mapping| Self {
            id: mapping.bedrock_item.id,
            stack_size: u16::from(stack.item_count),
            aux_value: VarUInt(mapping.bedrock_data),
            block_runtime_id: VarInt::from(mapping.bedrock_block_state),
            net_id: Some(stack.uid),
            ..Self::default()
        })
    }
}
