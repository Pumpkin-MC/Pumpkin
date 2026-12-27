use crate::{bedrock::network_item::NetworkItemDescriptor, serial::PacketWrite};

#[derive(PacketWrite)]
pub struct CreativeItemEntryPayload {
    #[serial(varint)]
    pub id: u32,

    // TODO: update inventory
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub item: NetworkItemDescriptor,

    #[serial(varint)]
    pub group_index: u32,
}
