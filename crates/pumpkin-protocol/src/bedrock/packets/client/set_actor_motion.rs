// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    bedrock::types::{ActorRuntimeID, PlayerInputTick},
    serial::PacketWrite,
};

/// Sent by the server to set the movement velocity of an entity (e.g. knockback or explosion velocity).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-actor-motion-packet/>
#[derive(PacketWrite)]
#[packet(40)]
pub struct CSetActorMotion {
    /// Runtime entity ID of the target actor.
    pub target_runtime_id: ActorRuntimeID,
    /// 3D velocity vector applied to the entity.
    pub motion: Vector3<f32>,
    /// Simulation tick number for server authoritative syncing.
    pub tick: PlayerInputTick,
}
