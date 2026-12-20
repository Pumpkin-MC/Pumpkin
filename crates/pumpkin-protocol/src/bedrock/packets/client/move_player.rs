// Last verified for v2259

use crate::{
    bedrock::types::{ActorRuntimeID, MovePlayerTeleportData, PlayerInputTick},
    serial::PacketWrite,
};
use pumpkin_macros::{TryFromRepr, packet};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

/// Sent by the server to update a player's movement, teleport, or view angle.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/move-player-packet/>
#[derive(PacketWrite, Debug)]
#[packet(19)]
pub struct CMovePlayer {
    /// Runtime entity ID of the player being moved.
    pub player_runtime_id: ActorRuntimeID,
    /// Absolute position coordinates in world space.
    pub position: Vector3<f32>,
    /// Pitch and yaw angles in degrees.
    pub rotation: Vector2<f32>,
    /// Horizontal head yaw rotation angle in degrees.
    pub y_head_rotation: f32,
    /// Movement mode (normal, reset, teleport, or rotation).
    pub position_mode: PositionMode,
    /// Whether the player is resting on the ground.
    pub on_ground: bool,
    /// Runtime entity ID of the vehicle the player is riding, or zero.
    pub riding_runtime_id: ActorRuntimeID,
    pub teleport_data: Option<MovePlayerTeleportData>,
    /// World simulation tick number.
    pub tick: PlayerInputTick,
}

/// Field `Position Mode` of:
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/move-player-packet/>
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, TryFromRepr)]
#[repr(u8)]
pub enum PositionMode {
    Normal,
    Respawn,
    Teleport,
    OnlyHeadRot,
}

impl From<PositionMode> for u8 {
    fn from(value: PositionMode) -> Self {
        value as Self
    }
}
