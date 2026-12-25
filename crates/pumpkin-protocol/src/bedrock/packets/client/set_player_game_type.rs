// Last verified for v2259

use crate::{bedrock::types::GameType, serial::PacketWrite};
use pumpkin_macros::packet;

/// Updates the player's active game mode (e.g. Survival, Creative, Spectator).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-player-game-type-packet/>
#[derive(PacketWrite)]
#[packet(62)]
pub struct CSetPlayerGameType {
    /// Target game mode to apply.
    pub player_game_type: GameType,
}
