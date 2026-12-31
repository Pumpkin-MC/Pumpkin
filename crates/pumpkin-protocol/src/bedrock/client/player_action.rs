// Last verified for v2169

use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{
    bedrock::server::player_action::PlayerActionType,
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketWrite,
};

/// Sent by the server to report a player action, such as a finished dimension change.
#[derive(PacketWrite)]
#[packet(36)]
pub struct CPlayerAction {
    /// Runtime entity ID of the player.
    pub player_runtime_id: VarULong,
    /// Specific action type reported.
    pub action: PlayerActionType,
    /// Coordinates of the target block involved in the action, or zero if none.
    pub block_position: BlockPos,
    /// Result block position, or zero if none.
    pub result_pos: BlockPos,
    /// Face of the block targeted by the action.
    pub face: VarInt,
}

impl CPlayerAction {
    /// Tells the client that its dimension change is done.
    #[must_use]
    pub const fn dimension_change_done(player_runtime_id: VarULong) -> Self {
        Self {
            player_runtime_id,
            action: PlayerActionType::ChangeDimensionAck,
            block_position: BlockPos::ZERO,
            result_pos: BlockPos::ZERO,
            face: VarInt(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bedrock::server::player_action::SPlayerAction, serial::PacketRead};

    #[test]
    fn round_trips() {
        let packet = CPlayerAction {
            player_runtime_id: VarULong(300),
            action: PlayerActionType::ChangeDimensionAck,
            block_position: BlockPos::new(1, 64, -2),
            result_pos: BlockPos::new(-3, 65, 4),
            face: VarInt(5),
        };
        let mut buf = Vec::new();
        packet.write(&mut buf).unwrap();
        let mut remaining = buf.as_slice();
        // Both directions share the packet's layout.
        let decoded = SPlayerAction::read(&mut remaining).unwrap();
        assert!(remaining.is_empty());
        assert_eq!(decoded.player_runtime_id, packet.player_runtime_id);
        assert!(matches!(
            decoded.action,
            PlayerActionType::ChangeDimensionAck
        ));
        assert_eq!(decoded.block_position, packet.block_position);
        assert_eq!(decoded.result_pos, packet.result_pos);
        assert_eq!(decoded.face, packet.face);
    }

    #[test]
    fn dimension_change_done_matches_the_bedrock_layout() {
        let mut bytes = Vec::new();
        CPlayerAction::dimension_change_done(VarULong(300))
            .write(&mut bytes)
            .unwrap();
        // Runtime ID 300, action 14 as a zigzag varint, two zero positions and the face.
        assert_eq!(bytes, [0xAC, 0x02, 0x1C, 0, 0, 0, 0, 0, 0, 0]);
    }
}
