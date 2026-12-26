// Last verified for v2259

use crate::{
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketRead,
};
use pumpkin_macros::packet;

/// Sent back by the client once the end credits concluded, so the server puts the
/// player back into the game.
// TODO: the protocol docs only say "a packet is sent back"; confirm it is this one, and
// its `credits_state` values, against a real client.
#[derive(PacketRead)]
#[packet(75)]
pub struct SShowCredits {
    /// Runtime entity identifier of the player viewing the credits.
    pub player_runtime_id: VarULong,
    /// State transition flag (0: credits started, 1: credits ended).
    pub credits_state: VarInt,
}

impl SShowCredits {
    pub const END: i32 = 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::{packets::client::CShowCredits, types::ActorRuntimeID},
        serial::PacketWrite,
    };

    #[test]
    fn credits_packet_round_trip() -> std::io::Result<()> {
        for state in [CShowCredits::START, CShowCredits::END] {
            let mut bytes = Vec::new();
            CShowCredits {
                player_runtime_id: ActorRuntimeID(300),
                credits_state: VarInt(state),
            }
            .write(&mut bytes)?;
            let mut input = bytes.as_slice();
            let packet = SShowCredits::read(&mut input)?;
            assert_eq!(packet.player_runtime_id, VarULong(300));
            assert_eq!(packet.credits_state, VarInt(state));
            assert!(input.is_empty());
        }
        Ok(())
    }
}
