// Last verified for v2259

use crate::{
    bedrock::types::{
        ActorRuntimeID, ActorUniqueID, PassengerOfBlockData, PropertySyncData, SyncedActorDataList,
        SyncedAttribute,
    },
    serial::PacketWrite,
};
use pumpkin_macros::packet;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use super::common::ActorLink;

/// Sent by the server to spawn non-player entities (mobs, projectiles, vehicles, items) on the client.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/add-actor-packet/
#[derive(PacketWrite)]
#[packet(13)]
pub struct CAddActor {
    /// Unique entity ID across sessions.
    pub target_actor_id: ActorUniqueID,
    /// Runtime entity ID for the current session.
    pub target_runtime_id: ActorRuntimeID,
    /// Entity type identifier (e.g. `minecraft:zombie` or `minecraft:arrow`).
    pub actor_type: String,
    /// World spawn coordinates.
    pub position: Vector3<f32>,
    /// Initial movement velocity vector.
    pub velocity: Vector3<f32>,
    /// Pitch (x) and yaw (y) rotation angles.
    pub rotation: Vector2<f32>,
    /// Horizontal head yaw rotation angle.
    pub y_head_rotation: f32,
    /// Body yaw rotation angle.
    pub y_body_rotation: f32,
    /// Entity attributes (health, movement speed, follow range).
    pub attributes_list: Vec<SyncedAttribute>,
    /// Metadata dictionary (flags, name tags, scale).
    pub actor_data: SyncedActorDataList,
    /// Dynamic Molang property synchronization data.
    pub synced_properties: PropertySyncData,
    /// Entity attachment links (e.g. passenger or leash connections).
    pub actor_links: Vec<ActorLink>,
    /// Optional block that the entity is riding.
    pub passenger_block_data: Option<PassengerOfBlockData>,
}
