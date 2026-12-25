// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::GameRulesChangedPacketData, serial::PacketWrite};

/// Sent by the server to update gamerules on the client (e.g. `showcoordinates` or `dodaylightcycle`).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/game-rules-changed-packet/>
#[derive(PacketWrite)]
#[packet(72)]
pub struct CGameRulesChanged {
    /// List of game rules being updated.
    pub rule_data: GameRulesChangedPacketData,
}
