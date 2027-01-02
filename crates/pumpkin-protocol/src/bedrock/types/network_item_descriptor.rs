use std::io::{Error, Read, Write};

use pumpkin_data::bedrock_recipe;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::Nbt;

use super::{
    ItemStackWrapper,
    item_stack_header::{ItemStackHeader, bedrock_mapping},
    item_user_data::write_user_data,
};
use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};

/// Describes a network item stack transmitted over the wire in Bedrock packets.
///
/// Contains the item runtime ID, count, aux/metadata value, block runtime state,
/// and variable user data including NBT, can-place, and can-destroy block filters.
#[derive(Default, Clone, Debug)]
pub struct NetworkItemDescriptor {
    /// Runtime item identifier.
    pub id: VarInt,
    /// Stack item count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Block runtime ID associated with the item (for block items).
    pub block_runtime_id: VarInt,

    // remainder is expansion of `User Data Buffer` (ItemInstanceUserData)
    /// NBT component data (display name, enchantments, etc.).
    pub nbt_data: Nbt,
    /// Block identifiers this item can be placed against in Adventure mode.
    pub place_on_blocks: Vec<String>,
    /// Block identifiers this tool can destroy in Adventure mode.
    pub destroy_blocks: Vec<String>,

    /// Shield blocking tick counter used for shield cooldown sync.
    pub shield_blocking_tick: i64,
}

impl PacketWrite for NetworkItemDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        ItemStackHeader {
            id: self.id.0 as i16,
            stack_size: self.stack_size,
            aux_value: self.aux_value,
            net_id: None,
            block_runtime_id: VarUInt(self.block_runtime_id.0 as u32),
        }
        .write(writer)?;
        self.write_user_data(writer)
    }
}

impl PacketRead for NetworkItemDescriptor {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let stack = ItemStackWrapper::read(reader)?;
        Ok(Self {
            id: VarInt::from(stack.id),
            stack_size: stack.stack_size,
            aux_value: stack.aux_value,
            block_runtime_id: stack.block_runtime_id,
            nbt_data: stack.nbt_data,
            place_on_blocks: stack.place_on_blocks,
            destroy_blocks: stack.destroy_blocks,
            shield_blocking_tick: stack.shield_blocking_tick,
        })
    }
}

impl NetworkItemDescriptor {
    /// Writes the 1.26.40 `NetworkItemInstanceDescriptor` used by creative and
    /// crafting packets. Regular item fields use the stack descriptor instead.
    pub fn write_item_instance<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        self.block_runtime_id.write(writer)?;
        self.write_user_data(writer)
    }

    fn write_user_data<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        write_user_data(
            writer,
            self.id.0,
            &self.nbt_data,
            &self.place_on_blocks,
            &self.destroy_blocks,
            self.shield_blocking_tick,
        )
    }
}

impl From<&bedrock_recipe::NetworkItemDescriptor> for NetworkItemDescriptor {
    fn from(item: &bedrock_recipe::NetworkItemDescriptor) -> Self {
        Self {
            id: VarInt::from(item.id),
            stack_size: item.stack_size,
            aux_value: VarUInt(item.aux_value),
            block_runtime_id: VarInt(item.block_runtime_id),
            nbt_data: item.nbt_data.as_ref().map(Nbt::from).unwrap_or_default(),
            ..Self::default()
        }
    }
}

impl From<&ItemStack> for NetworkItemDescriptor {
    fn from(stack: &ItemStack) -> Self {
        bedrock_mapping(stack).map_or_else(Self::default, |mapping| Self {
            id: VarInt::from(mapping.bedrock_item.id),
            stack_size: u16::from(stack.item_count),
            aux_value: VarUInt(mapping.bedrock_data),
            block_runtime_id: VarInt::from(mapping.bedrock_block_state),
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::item::BedrockItem;
    use pumpkin_nbt::compound::NbtCompound;

    use super::*;

    #[test]
    fn user_data_is_fixed_width_little_endian() {
        let mut nbt = NbtCompound::new();
        nbt.put_int("Damage", 5);
        let item = NetworkItemDescriptor {
            id: VarInt::from(BedrockItem::DIAMOND_SWORD.id),
            stack_size: 1,
            nbt_data: nbt.into(),
            place_on_blocks: vec!["stone".to_string()],
            ..Default::default()
        };
        let mut encoded = Vec::new();
        item.write(&mut encoded).unwrap();
        assert!(encoded.ends_with(
            b"\xff\xff\x01\x0a\0\0\x03\x06\0Damage\x05\0\0\0\0\x01\0\0\0\x05\0stone\0\0\0\0"
        ));

        let decoded = NetworkItemDescriptor::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.nbt_data.get_int("Damage"), Some(5));
        assert_eq!(decoded.place_on_blocks, item.place_on_blocks);
    }
}
