use std::io::{Error, Read, Write};
use std::num::NonZero;

use pumpkin_data::item::BedrockItem;
use pumpkin_data::item_stack::ItemStack;

use super::{
    item_stack_header::{ItemStackHeader, bedrock_mapping},
    item_user_data::read_user_data,
};
use crate::{
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite, write_list},
};

/// Compact network item stack descriptor with unparsed raw extra data bytes.
#[derive(Default, Clone, Debug)]
pub struct NetworkItemStackDescriptor {
    /// Item runtime ID.
    pub id: i16,
    /// Stack count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarUInt,
    /// Serialized user data buffer (NBT, filters).
    pub extra_data: Vec<u8>,
    /// Unique network stack ID.
    pub net_id: Option<NonZero<i32>>,
}

impl PacketWrite for NetworkItemStackDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        ItemStackHeader {
            id: self.id,
            stack_size: self.stack_size,
            aux_value: self.aux_value,
            net_id: self.net_id,
            block_runtime_id: self.block_runtime_id,
        }
        .write(writer)?;
        write_list(writer, &self.extra_data)
    }
}

impl PacketRead for NetworkItemStackDescriptor {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let header = ItemStackHeader::read(reader)?;
        Ok(Self {
            id: header.id,
            stack_size: header.stack_size,
            aux_value: header.aux_value,
            block_runtime_id: header.block_runtime_id,
            extra_data: read_user_data(reader)?,
            net_id: header.net_id,
        })
    }
}

impl From<&ItemStack> for NetworkItemStackDescriptor {
    fn from(stack: &ItemStack) -> Self {
        bedrock_mapping(stack).map_or_else(Self::default, |mapping| {
            // Empty NBT followed by empty can-place and can-destroy lists.
            let mut extra_data = vec![0; 10];
            if mapping.bedrock_item.id == BedrockItem::SHIELD.id {
                // The blocking tick.
                extra_data.extend([0; 8]);
            }
            Self {
                id: mapping.bedrock_item.id,
                stack_size: u16::from(stack.item_count),
                aux_value: VarUInt(mapping.bedrock_data),
                block_runtime_id: VarUInt(u32::from(mapping.bedrock_block_state)),
                extra_data,
                net_id: Some(stack.uid),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::item::Item;

    use super::*;
    use crate::bedrock::types::NetworkItemDescriptor;

    #[test]
    fn shields_carry_their_blocking_tick() {
        let stack = ItemStack::new(1, &Item::SHIELD);
        let mut encoded = Vec::new();
        NetworkItemStackDescriptor::from(&stack)
            .write(&mut encoded)
            .unwrap();
        let mut data = encoded.as_slice();
        NetworkItemDescriptor::read(&mut data).unwrap();
        assert!(data.is_empty());
    }
}
