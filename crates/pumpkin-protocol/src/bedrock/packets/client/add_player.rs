// Last verified for v2259

use crate::{
    bedrock::{
        network_item::NetworkItemStackDescriptor,
        packets::client::GameType,
        types::{ActorRuntimeID, PassengerOfBlockData, PropertySyncData, SyncedActorDataList},
    },
    serial::PacketWrite,
};
use pumpkin_macros::packet;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use uuid::Uuid;

use super::common::{ActorLink, BuildPlatform, SerializedAbilitiesData};

/// Sent by the server to spawn another player client-side into the world.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/add-player-packet/
#[derive(PacketWrite)]
#[packet(12)]
pub struct CAddPlayer {
    /// UUID of the player being spawned.
    pub uuid: Uuid,
    /// Player display username.
    pub player_name: String,
    /// Session-unique runtime entity ID for the player.
    pub target_runtime_id: ActorRuntimeID,
    /// Platform-specific chat identifier string.
    pub platform_chat_id: String,
    /// Spawn coordinates in world space.
    pub position: Vector3<f32>,
    /// Initial movement velocity.
    pub velocity: Vector3<f32>,
    /// Pitch (x) and yaw (y) rotation angles.
    pub rotation: Vector2<f32>,
    /// Horizontal head yaw rotation angle.
    pub y_head_rotation: f32,
    /// Item stack currently held in the main hand.
    pub carried_item: NetworkItemStackDescriptor,
    /// Game mode of the player.
    pub player_game_type: GameType,
    /// Entity metadata flags and properties.
    pub entity_data: SyncedActorDataList,
    /// Dynamic Molang property synchronization.
    pub synced_properties: PropertySyncData,
    /// Permissions and ability layers for this player.
    pub abilities_data: SerializedAbilitiesData,
    /// Vehicle and attachment links.
    pub actor_links: Vec<ActorLink>,
    /// Optional block that the player is riding.
    pub passenger_block_data: Option<PassengerOfBlockData>,
    /// Unique device ID of the client device.
    pub device_id: String,
    /// Operating system platform of the player.
    pub build_platform: BuildPlatform,
}
