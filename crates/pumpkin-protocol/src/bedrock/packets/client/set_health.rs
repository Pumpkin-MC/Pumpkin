// Last verified for v2259

use crate::{codec::var_int::VarInt, serial::PacketWrite};
use pumpkin_macros::packet;

/// Updates player health (legacy packet; attribute updates are typically preferred).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-health-packet/>
#[derive(PacketWrite)]
#[packet(42)]
pub struct CSetHealth {
    /// New health value assigned to the player.
    pub health: VarInt,
}
