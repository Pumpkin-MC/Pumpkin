// Last verified for v2169

use crate::{
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketRead,
};
use pumpkin_macros::packet;

/// Sent back by the client once the end credits concluded, so the server puts the
/// player back into the game.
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
