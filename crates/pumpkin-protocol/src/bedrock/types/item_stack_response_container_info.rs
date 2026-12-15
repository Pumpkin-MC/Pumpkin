use crate::{
    bedrock::{network_item::FullContainerName, types::ItemStackResponseSlotInfo},
    serial::PacketWrite,
};

#[derive(PacketWrite, Debug, Clone)]
pub struct ItemStackResponseContainerInfo {
    pub full_container_name: FullContainerName,
    pub slots: Vec<ItemStackResponseSlotInfo>,
}
