// Last verified for v2259

use crate::{bedrock::types::ActorRuntimeID, codec::var_int::VarInt, serial::PacketWrite};
use pumpkin_macros::packet;

/// Displays or dismisses the end-game rolling credits screen.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/show-credits-packet/>
#[derive(PacketWrite)]
#[packet(75)]
pub struct CShowCredits {
    /// Runtime entity identifier of the player viewing the credits.
    pub player_runtime_id: ActorRuntimeID,
    /// State transition flag (0: start showing credits, 1: stop showing credits).
    pub credits_state: VarInt,
}

impl CShowCredits {
    /// The credits start rolling.
    pub const START: i32 = 0;
    /// The credits ended; what the client sends back once they are over.
    pub const END: i32 = 1;
}
