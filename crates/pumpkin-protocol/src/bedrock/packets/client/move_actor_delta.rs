// Last verified for v2259

use crate::{bedrock::types::MoveActorDeltaData, serial::PacketWrite};
use pumpkin_macros::packet;

/// Bandwidth-optimized delta movement packet for updating an entity's position and rotation.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/move-actor-delta-packet/>
#[derive(PacketWrite)]
#[packet(111)]
pub struct CMoveActorDelta {
    pub move_data: MoveActorDeltaData,
}

#[cfg(test)]
mod tests {
    use crate::codec::var_ulong::VarULong;

    use super::*;

    #[test]
    fn move_actor_delta_appends_tick_after_flags() {
        let packet = CMoveActorDelta {
            move_data: MoveActorDeltaData {
                entity_runtime_id: VarULong(1),
                flags: 0,
                x: 0.0,
                y: 0.0,
                z: 0.0,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                tick: VarULong(300),
            },
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();
        assert_eq!(bytes, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 172, 2]);
    }
}
