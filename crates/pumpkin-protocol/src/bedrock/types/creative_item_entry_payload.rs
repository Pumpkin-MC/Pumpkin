use std::io::{Error, Write};

use crate::{
    bedrock::network_item::NetworkItemDescriptor, codec::var_uint::VarUInt, serial::PacketWrite,
};

pub struct CreativeItemEntryPayload {
    pub id: VarUInt,

    // TODO: update inventory
    pub item: NetworkItemDescriptor,

    pub group_index: VarUInt,
}

impl PacketWrite for CreativeItemEntryPayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.item.write_item_instance(writer)?;
        self.group_index.write(writer)
    }
}
