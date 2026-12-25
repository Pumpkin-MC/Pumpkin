use crate::{
    bedrock::types::{
        CommandPermissionLevel, PlayerPermissionLevel, SerializedAbilitiesDataSerializedLayer,
    },
    serial::PacketWrite,
};

/// Serialized abilities data containing permissions and ability bitmasks for a player.
#[derive(Clone, PacketWrite)]
pub struct SerializedAbilitiesData {
    /// Unique entity ID of the target player.
    pub target_player_raw_id: i64,
    /// Permission level shown in the player list.
    pub player_permissions: PlayerPermissionLevel,
    /// Level determining what command categories the player can invoke.
    pub command_permissions: CommandPermissionLevel,
    /// Ability layers specifying capabilities (flight, invulnerability, etc.).
    pub layers: Vec<SerializedAbilitiesDataSerializedLayer>,
}
