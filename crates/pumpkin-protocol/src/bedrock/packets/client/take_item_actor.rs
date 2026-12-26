// Last verified for v2259

use crate::{bedrock::types::ActorRuntimeID, serial::PacketWrite};
use pumpkin_macros::packet;

/// Sent by the server when an entity or player picks up a dropped item, playing the pickup animation.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/take-item-actor-packet/>
#[derive(PacketWrite)]
#[packet(17)]
pub struct CTakeItemActor {
    /// Runtime entity ID of the item entity being collected.
    pub item_runtime_id: ActorRuntimeID,
    /// Runtime entity ID of the collector entity that picked up the item.
    pub actor_runtime_id: ActorRuntimeID,
}
