// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    bedrock::types::{ActorRuntimeID, RespawnState},
    serial::{PacketRead, PacketWrite},
};

/// Bidirectional packet managing player respawning and client spawn readiness.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/respawn-packet/>
#[derive(PacketRead, PacketWrite)]
#[packet(45)]
pub struct BRespawn {
    /// World coordinates where the player is to respawn.
    pub position: Vector3<f32>,
    /// Stage of the respawn lifecycle.
    pub state: RespawnState,
    /// Runtime entity ID of the respawning player.
    pub player_runtime_id: ActorRuntimeID,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial::PacketRead;

    #[test]
    fn respawn_packet_roundtrip() {
        let packet = BRespawn {
            position: Vector3::new(1.5, 64.0, -2.25),
            state: RespawnState::ReadyToSpawn,
            player_runtime_id: ActorRuntimeID(42),
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();

        let decoded = BRespawn::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.position, packet.position);
        assert_eq!(decoded.state, packet.state);
        assert_eq!(decoded.player_runtime_id, packet.player_runtime_id);
    }
}
