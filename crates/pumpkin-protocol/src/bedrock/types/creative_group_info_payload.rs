use crate::{
    bedrock::{network_item::NetworkItemDescriptor, types::CreativeCategory},
    serial::PacketWrite,
};

#[derive(PacketWrite)]
pub struct CreativeGroupInfoPayload {
    pub creative_category: CreativeCategory,
    pub name: String,

    // TODO: update inventory
    #[serial(write_with = NetworkItemDescriptor::write_item_instance)]
    pub group_icon_item: NetworkItemDescriptor,
}
