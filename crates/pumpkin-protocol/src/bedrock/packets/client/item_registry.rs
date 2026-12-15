use pumpkin_macros::packet;

use crate::{bedrock::types::ItemData, serial::PacketWrite};

/// Sent by the server to register custom and vanilla item identifiers with their component definitions.
#[derive(PacketWrite)]
#[packet(162)]
pub struct CItemRegistry {
    // https://mojang.github.io/bedrock-protocol-docs/docs/ItemRegistryPacket.html
    /// List of registered item definitions and their component NBT data.
    pub items: Vec<ItemData>,
}
