// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{PacketCompressionAlgorithm, SctpRecoveryProfile},
    serial::PacketWrite,
};

/// Sent by the server in response to [`SRequestNetworkSettings`](crate::bedrock::packets::server::request_network_settings::SRequestNetworkSettings) to configure packet compression and client throttling.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/network-settings-packet/>
#[derive(PacketWrite)]
#[packet(143)]
pub struct CNetworkSettings {
    /// Byte size threshold above which packet payloads are compressed. If zero, packets are uncompressed.
    pub compression_threshold: u16,
    /// The compression algorithm to use.
    pub compression_algorithm: PacketCompressionAlgorithm,
    /// Whether the client should throttle player ticking when player count exceeds threshold.
    pub client_throttle_enabled: bool,
    /// Player count limit before the client activates throttling.
    pub client_throttle_threshold: u8,
    /// Fraction of players ticked per frame when throttling is engaged.
    pub client_throttle_scalar: f32,
    /// Recovery profile used when retrying lost SCTP data.
    pub sctp_recovery_profile: SctpRecoveryProfile,
}
