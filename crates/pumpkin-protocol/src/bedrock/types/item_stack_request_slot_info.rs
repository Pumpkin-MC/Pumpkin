use crate::serial::{PacketRead, PacketWrite};

use crate::bedrock::network_item::FullContainerName;

#[derive(Debug, PacketRead, PacketWrite)]
pub struct ItemStackRequestSlotInfo {
    pub container_name: FullContainerName,
    pub slot_id: u8,
    pub stack_id: i32,
}
