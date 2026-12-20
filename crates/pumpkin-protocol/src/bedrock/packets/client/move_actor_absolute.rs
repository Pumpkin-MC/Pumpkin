// Last verified for v2259

use crate::{bedrock::types::MoveActorAbsoluteData, serial::PacketWrite};
use pumpkin_macros::packet;

/// Sent by the server to update an entity's absolute position and rotation angles.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/move-actor-absolute-packet/>
#[derive(PacketWrite)]
#[packet(18)]
pub struct CMoveActorAbsolute {
    pub move_data: MoveActorAbsoluteData,
}
