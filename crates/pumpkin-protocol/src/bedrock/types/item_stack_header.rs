use std::io::{Error, Read, Write};
use std::num::NonZero;

use pumpkin_data::item::JavaToBedrockItemMapping;
use pumpkin_data::item_stack::ItemStack;

use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};

/// The fields every item stack starts with, before its user data.
pub(super) struct ItemStackHeader {
    pub(super) id: i16,
    pub(super) stack_size: u16,
    pub(super) aux_value: VarUInt,
    pub(super) net_id: Option<NonZero<i32>>,
    pub(super) block_runtime_id: VarUInt,
}

impl PacketWrite for ItemStackHeader {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        self.net_id.map(|id| VarInt(id.get())).write(writer)?;
        self.block_runtime_id.write(writer)
    }
}

impl PacketRead for ItemStackHeader {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self {
            id: i16::read(reader)?,
            stack_size: u16::read(reader)?,
            aux_value: VarUInt::read(reader)?,
            net_id: Option::<VarInt>::read(reader)?.and_then(|id| NonZero::new(id.0)),
            block_runtime_id: VarUInt::read(reader)?,
        })
    }
}

// TODO: names, lore, enchantments, damage and potion types are not sent yet.
pub(super) const fn bedrock_mapping(
    stack: &ItemStack,
) -> Option<&'static JavaToBedrockItemMapping> {
    if stack.is_empty() {
        return None;
    }
    JavaToBedrockItemMapping::from_java_item_id(stack.get_item().id)
}
