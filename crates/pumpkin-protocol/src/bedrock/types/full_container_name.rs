use super::ContainerName;
use crate::serial::{PacketRead, PacketWrite};

/// Container identifier paired with an optional dynamic session ID for complex inventories.
#[derive(PacketWrite, PacketRead, Clone, Debug, PartialEq, Eq)]
pub struct FullContainerName {
    /// Specific container slot category.
    pub container_name: ContainerName,
    /// Dynamic ID assigned to temporary containers (e.g. trading or crafting).
    pub dynamic_id: Option<u32>,
}
