// Last verified for v2259

use crate::serial::PacketRead;
use pumpkin_macros::packet;

/// Sent by the client after receiving PlayStatus(PlayerSpawn) to signal that world initialization is complete.
#[derive(PacketRead)]
#[packet(113)]
pub struct SSetLocalPlayerAsInitialized {
    /// Runtime entity ID assigned to the player in `StartGame`.
    #[serial(varint)]
    pub player_id: u64,
}
