// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{bedrock::types::Action, serial::PacketRead};

/// Sent by the client when interacting with an entity (mounting, NPC dialogue, opening inventory).
#[derive(Debug, PacketRead)]
#[packet(33)]
pub struct SInteract {
    /// Type of interaction performed.
    pub action: Action,
    /// Runtime entity ID of the target entity.
    #[serial(varint)]
    pub target_runtime_id: u64,
    /// Interaction hit position vector, present for mouse/touch interactions.
    pub position: Option<Vector3<f32>>,
}
