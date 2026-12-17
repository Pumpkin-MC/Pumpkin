// Last verified for v2259

use crate::{
    bedrock::network_item::{FullContainerName, NetworkItemStackDescriptor},
    codec::var_uint::VarUInt,
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Sent by the server to update a single item slot within an open inventory container.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/inventory-slot-packet/
#[derive(PacketWrite)]
#[packet(50)]
pub struct CInventorySlot {
    /// Window ID of the container being updated.
    pub container_id: u8,
    /// Slot index within the container.
    pub slot: VarUInt,
    /// Optional full container descriptor.
    pub full_container_name: Option<FullContainerName>,
    /// Optional storage item descriptor.
    pub storage_item: Option<NetworkItemStackDescriptor>,
    /// New item stack descriptor placed into the slot.
    pub item: NetworkItemStackDescriptor,
}
