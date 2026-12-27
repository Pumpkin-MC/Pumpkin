// Last verified for v2259

use crate::{
    bedrock::network_item::{FullContainerName, NetworkItemStackDescriptor},
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Sent by the server to update a single item slot within an open inventory container.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/inventory-slot-packet/>
#[derive(PacketWrite)]
#[packet(50)]
pub struct CInventorySlot {
    /// Window ID of the container being updated.
    ///
    /// NOTE: this diverges from the official docs and Endstone dumps
    /// (both reflect on Cereal)
    ///
    /// Docs say `u8` (+ compression), while actual implementations
    /// (gophertunnel, bedrock-rs) use `VarUInt`.
    ///
    /// `CInventoryContent` is documented with a `VarUInt` as `container_id`.
    ///
    /// Until more changes to the protocol(/docs) are made to clarify this,
    /// `VarUInt` seems to make more sense.
    #[serial(varint)]
    pub container_id: u32,
    /// Slot index within the container.
    #[serial(varint)]
    pub slot: u32,
    /// Optional full container descriptor.
    pub full_container_name: Option<FullContainerName>,
    /// Optional storage item descriptor.
    pub storage_item: Option<NetworkItemStackDescriptor>,
    /// New item stack descriptor placed into the slot.
    pub item: NetworkItemStackDescriptor,
}
