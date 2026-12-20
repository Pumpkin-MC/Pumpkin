// Last verified for v2259

use pumpkin_macros::packet;

use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

/// Synchronizes world difficulty level to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-difficulty-packet/>
#[derive(PacketWrite)]
#[packet(60)]
pub struct CSetDifficulty {
    /// World difficulty value (0: Peaceful, 1: Easy, 2: Normal, 3: Hard).
    pub difficulty: VarUInt,
}
