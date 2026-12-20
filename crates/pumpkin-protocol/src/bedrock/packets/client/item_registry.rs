// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::ItemData, serial::PacketWrite};

/// Sent by the server to register custom and vanilla item identifiers with their component definitions.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/item-registry-packet/>
#[derive(PacketWrite)]
#[packet(162)]
pub struct CItemRegistry {
    /// List of registered item definitions and their component NBT data.
    pub item_data: Vec<ItemData>,
}
