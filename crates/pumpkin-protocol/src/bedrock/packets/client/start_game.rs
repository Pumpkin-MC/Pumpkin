// Last verified for v2259

use crate::{
    bedrock::types::{
        ActorRuntimeID, ActorUniqueID, BlockProperty, GameType, LevelSettings, NetworkPermissions,
        ServerJoinInformation, ServerTelemetryData, SyncedPlayerMovementSettings,
    },
    codec::var_int::VarInt,
    serial::PacketWrite,
};
use pumpkin_macros::packet;
use pumpkin_nbt::NbtCompound;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use uuid::Uuid;

/// Sent by the server to initialize the client's world, spawn coordinates, gamerules, and entity runtime ID.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/start-game-packet/>
#[derive(PacketWrite)]
#[packet(11)]
pub struct CStartGame {
    /// Persistent unique ID of the player entity across sessions.
    pub entity_id: ActorUniqueID,
    /// Runtime entity ID uniquely identifying the player during the current session.
    pub runtime_entity_id: ActorRuntimeID,
    /// Initial game mode assigned to the player.
    pub game_type: GameType,
    /// World coordinates where the player spawns.
    pub position: Vector3<f32>,
    /// Initial pitch & yaw rotation angles.
    pub rotation: Vector2<f32>,
    /// World and dimension settings (generator, seed, difficulty, gamerules).
    pub settings: LevelSettings,

    /// Unique level identifier string.
    pub level_id: String,
    /// Display name of the world shown in menus.
    pub level_name: String,
    /// Template ID for marketplace worlds.
    pub template_content_identity: String,
    /// True if the world is running in trial mode.
    pub is_trial: bool,

    pub movement_settings: SyncedPlayerMovementSettings,

    /// Current in-game world time in ticks.
    pub level_current_time: u64,
    /// Player's enchanting seed for deterministic enchanting tables.
    pub enchantment_seed: VarInt,
    /// Custom block property definitions registered on the server.
    pub block_properties: Vec<BlockProperty>,

    /// Correlation ID string used for telemetry and matchmaking.
    pub multiplayer_correlation_id: String,
    /// Whether the modern item stack network manager is enabled.
    pub enable_item_stack_net_manager: bool,
    /// Version string of the server software.
    pub server_version: String,

    pub player_property_data: NbtCompound,

    /// CRC64 checksum of the block state registry.
    pub server_block_type_registry_checksum: u64,
    /// UUID of the world template if created from a template.
    pub world_template_id: Uuid,

    /// Whether client-side chunk generation is enabled.
    pub server_enabled_clientside_generation: bool,
    /// Whether block runtime IDs are cryptographic hashes instead of sequential IDs.
    pub blocknetworkids_are_hashes: bool,

    pub network_permissions: NetworkPermissions,

    // 2 Optionals is what we need Mojang :cap:
    /// Server connection information.
    pub server_configuration_join_into: Option<ServerJoinInformation>,
    /// Telemetry and session tracking identifiers.
    pub server_telemetry_data: ServerTelemetryData,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_nbt::compound::NbtCompound;

    #[test]
    fn block_property_serializes_with_bedrock_nbt() {
        let prop = BlockProperty::new("custom:block", NbtCompound::new());
        let mut encoded = Vec::new();
        prop.write(&mut encoded).expect("serialize block property");

        // Length of "custom:block" is 12 (VarUInt: 12)
        assert_eq!(encoded[0], 12);
        assert_eq!(&encoded[1..13], b"custom:block");
        // Root compound tag ID (10) followed by empty string length and END tag (0)
        assert_eq!(&encoded[13..], &[10, 0, 0]);
    }
}
