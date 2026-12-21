use crate::{
    bedrock::network_item::NetworkItemDescriptor, codec::var_uint::VarUInt, serial::PacketWrite,
};

#[derive(PacketWrite)]
pub struct CreativeItemEntryPayload {
    pub id: VarUInt,

    // TODO: update inventory
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub item: NetworkItemDescriptor,

    pub group_index: VarUInt,
}
