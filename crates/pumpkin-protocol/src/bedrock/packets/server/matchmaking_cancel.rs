// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketRead;

/// Sent by the client to request cancellation of the matchmaking ticket it currently holds.
#[derive(Debug, PacketRead)]
#[packet(356)]
pub struct SMatchmakingCancel;
