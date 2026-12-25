// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::serial::PacketWrite;

/// Sent by the server to open the sign text editor on the Bedrock client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/open-sign-packet/>
#[derive(PacketWrite)]
#[packet(303)]
pub struct COpenSign {
    /// Position of the sign being edited.
    pub pos: BlockPos,
    /// Whether the front side of the sign is being edited.
    pub is_front_side: bool,
}

impl COpenSign {
    #[must_use]
    pub const fn new(pos: BlockPos, is_front_side: bool) -> Self {
        Self { pos, is_front_side }
    }
}
