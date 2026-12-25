use crate::{bedrock::network_item::NetworkItemDescriptor, serial::PacketRead};

pub const MAX_INVENTORY_ACTIONS: u32 = 100;

#[derive(Debug, PacketRead)]
pub struct InventoryAction {
    #[serial(varint)]
    pub source_type: u32,
    pub window_id: Option<i8>,
    #[serial(varint)]
    pub source_flags: Option<u32>,
    #[serial(varint)]
    pub inventory_slot: u32,
    pub old_item: NetworkItemDescriptor,
    pub new_item: NetworkItemDescriptor,
}
