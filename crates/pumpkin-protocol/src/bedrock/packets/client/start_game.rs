// Last verified for v2259

use crate::{
    bedrock::types::{
        BlockProperty, GameType, LevelSettings, ServerJoinInformation, ServerTelemetryData,
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    serial::PacketWrite,
};
use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;
use uuid::Uuid;

/// Sent by the server to initialize the client's world, spawn coordinates, gamerules, and entity runtime ID.
#[derive(PacketWrite)]
#[packet(11)]
pub struct CStartGame {
    /// Persistent unique ID of the player entity across sessions.
    pub entity_id: VarLong,
    /// Runtime entity ID uniquely identifying the player during the current session.
    pub runtime_entity_id: VarULong,
    /// Initial game mode assigned to the player.
    pub player_gamemode: GameType,
    /// World coordinates where the player spawns.
    pub position: Vector3<f32>,
    /// Initial pitch rotation angle.
    pub pitch: f32,
    /// Initial yaw rotation angle.
    pub yaw: f32,
    /// World and dimension settings (generator, seed, difficulty, gamerules).
    pub level_settings: LevelSettings,

    /// Unique level identifier string.
    pub level_id: String,
    /// Display name of the world shown in menus.
    pub level_name: String,
    /// Template ID for marketplace worlds.
    pub premium_world_template_id: String,
    /// True if the world is running in trial mode.
    pub is_trial: bool,

    /// Number of movement ticks kept in rewind history for server authoritative movement.
    pub rewind_history_size: VarInt,
    /// True if block breaking progress is checked and controlled by the server.
    pub server_authoritative_block_breaking: bool,

    /// Current in-game world time in ticks.
    pub current_level_time: u64,
    /// Player's enchanting seed for deterministic enchanting tables.
    pub enchantment_seed: VarInt,
    /// Custom block property definitions registered on the server.
    pub block_properties: Vec<BlockProperty>,

    /// Correlation ID string used for telemetry and matchmaking.
    pub multiplayer_correlation_id: String,
    /// Whether the modern item stack network manager is enabled.
    pub enable_itemstack_net_manager: bool,
    /// Version string of the server software.
    pub server_version: String,

    //pub player_property_data: NbtCompound
    pub compound_id: i8,
    pub compound_len: VarUInt,
    pub compound_end: i8,

    /// CRC64 checksum of the block state registry.
    pub block_registry_checksum: u64,
    /// UUID of the world template if created from a template.
    pub world_template_id: Uuid,

    /// Whether client-side chunk generation is enabled.
    pub enable_clientside_generation: bool,
    /// Whether block runtime IDs are cryptographic hashes instead of sequential IDs.
    pub blocknetwork_ids_are_hashed: bool,
    /// Whether entity and environment sounds are validated by the server.
    pub server_auth_sounds: bool,

    // 2 Optionals is what we need Mojang :cap:
    /// Server connection information.
    pub server_join_information: Option<ServerJoinInformation>,
    /// Telemetry and session tracking identifiers.
    pub telemetry: ServerTelemetryData,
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
