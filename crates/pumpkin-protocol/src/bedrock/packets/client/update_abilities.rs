// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::SerializedAbilitiesData, serial::PacketWrite};

/// Updates player movement and interaction abilities such as flight and build permissions.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/update-abilities-packet/>
#[packet(187)]
#[derive(PacketWrite)]
pub struct CUpdateAbilities {
    /// Serialized ability layers and permission parameters.
    pub data: SerializedAbilitiesData,
}
