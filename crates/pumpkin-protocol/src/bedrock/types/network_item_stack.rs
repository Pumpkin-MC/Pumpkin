use std::io::{Error, Read};

use super::item_user_data::read_user_data;
use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::PacketRead,
};

/// Compact representation of an item stack in network transactions with raw extra data bytes.
#[derive(Debug, Clone)]
pub struct NetworkItemStack {
    /// Runtime item ID.
    pub id: VarInt,
    /// Stack count.
    pub count: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarInt,
    /// Raw unparsed extra user data buffer.
    pub extra_data: Vec<u8>,
}

impl PacketRead for NetworkItemStack {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self {
            id: VarInt::read(reader)?,
            count: u16::read(reader)?,
            aux_value: VarUInt::read(reader)?,
            block_runtime_id: VarInt::read(reader)?,
            extra_data: read_user_data(reader)?,
        })
    }
}
