use pumpkin_macros::packet;

use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

/// Sent by the server to update gamerules on the client (e.g. `showcoordinates` or `dodaylightcycle`).
#[derive(PacketWrite)]
#[packet(72)]
pub struct CGamerulesChanged {
    /// List of game rules being updated.
    pub rule_data: Vec<GameRule>,
}
