// Last verified for v2169

use pumpkin_macros::packet;

use crate::{bedrock::packets::client::SerializedAbilitiesData, serial::PacketWrite};

/// Updates player movement and interaction abilities such as flight and build permissions.
#[packet(187)]
#[derive(PacketWrite)]
pub struct CUpdateAbilities {
    /// Serialized ability layers and permission parameters.
    pub data: SerializedAbilitiesData,
}
