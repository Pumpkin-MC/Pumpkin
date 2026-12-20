// Last verified for v2259

use crate::{
    bedrock::{
        network_item::NetworkItemStackDescriptor,
        types::{ActorRuntimeID, ActorUniqueID, SyncedActorDataList},
    },
    serial::PacketWrite,
};
use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

/// Sent by the server to spawn a dropped item entity in the world.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/add-item-actor-packet/>
#[derive(PacketWrite)]
#[packet(15)]
pub struct CAddItemActor {
    /// Persistent unique entity ID of the dropped item entity.
    pub target_actor_id: ActorUniqueID,
    /// Runtime entity ID for the current session.
    pub target_runtime_id: ActorRuntimeID,
    /// Item stack representation of the dropped item.
    pub item: NetworkItemStackDescriptor,
    /// World spawn coordinates.
    pub position: Vector3<f32>,
    /// Movement velocity vector.
    pub velocity: Vector3<f32>,
    /// Metadata dictionary for the item entity.
    pub entity_data: SyncedActorDataList,
    /// Whether the item originated from fishing.
    pub is_from_fishing: bool,
}
