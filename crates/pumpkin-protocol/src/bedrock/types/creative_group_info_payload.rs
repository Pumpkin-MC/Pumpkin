use std::io::{Error, Write};

use crate::{
    bedrock::{network_item::NetworkItemDescriptor, types::CreativeCategory},
    serial::PacketWrite,
};

pub struct CreativeGroupInfoPayload {
    pub creative_category: CreativeCategory,
    pub name: String,

    // TODO: update inventory
    pub group_icon_item: NetworkItemDescriptor,
}

impl PacketWrite for CreativeGroupInfoPayload {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.creative_category.write(writer)?;
        self.name.write(writer)?;
        self.group_icon_item.write_item_instance(writer)
    }
}
