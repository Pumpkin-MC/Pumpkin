// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{ActorRuntimeID, AttributeData, PlayerInputTick},
    serial::PacketWrite,
};

/// Sent by the server to update an entity's attribute values (e.g. health, absorption, movement speed, hunger).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/update-attributes-packet/>
#[derive(PacketWrite)]
#[packet(29)]
pub struct CUpdateAttributes {
    /// Runtime entity ID of the target actor.
    pub target_runtime_id: ActorRuntimeID,
    /// List of attributes with their current bounds, values, and modifiers.
    pub attribute_list: Vec<AttributeData>,
    /// Simulation tick number for sync verification.
    pub tick: PlayerInputTick,
}
