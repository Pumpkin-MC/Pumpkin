// Last verified for v2259

use crate::serial::PacketWrite;
use pumpkin_macros::packet;

/// Removes a scoreboard objective, hiding it from the player's screen.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/remove-objective-packet/>
#[derive(PacketWrite)]
#[packet(106)]
pub struct CRemoveObjective {
    /// Identifier of the active objective to remove.
    pub objective_name: String,
}
