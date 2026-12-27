use pumpkin_util::math::position::BlockPos;

use crate::{
    bedrock::types::{Experiments, GamePublishSetting, GameRule, GameType},
    serial::PacketWrite,
};

#[derive(PacketWrite)]
pub struct LevelSettings {
    // https://mojang.github.io/bedrock-protocol-docs/html/LevelSettings.html
    pub seed: u64,

    // Spawn Settings
    // https://mojang.github.io/bedrock-protocol-docs/html/SpawnSettings.html
    pub spawn_biome_type: i16,
    pub custom_biome_name: String,
    #[serial(varint)]
    pub dimension: i32,

    // Level Settings
    #[serial(varint)]
    pub generator_type: i32,
    pub world_gamemode: GameType,
    pub hardcore: bool,
    #[serial(varint)]
    pub difficulty: i32,
    pub spawn_position: BlockPos,
    pub has_achievements_disabled: bool,
    #[serial(varint)]
    pub editor_world_type: i32,
    pub is_created_in_editor: bool,
    pub is_exported_from_editor: bool,
    pub editor_level_migration_version: u8,
    #[serial(varint)]
    pub day_cycle_stop_time: i32,
    #[serial(varint)]
    pub education_edition_offer: u32,
    pub has_education_features_enabled: bool,
    pub education_product_id: String,
    pub rain_level: f32,
    pub lightning_level: f32,
    pub has_confirmed_platform_locked_content: bool,
    pub was_multiplayer_intended: bool,
    pub was_lan_broadcasting_intended: bool,
    pub xbox_live_broadcast_setting: GamePublishSetting,
    pub platform_broadcast_setting: GamePublishSetting,
    pub commands_enabled: bool,
    pub is_texture_packs_required: bool,

    pub rule_data: Vec<GameRule>,
    pub experiments: Experiments,

    pub bonus_chest: bool,
    pub has_start_with_map_enabled: bool,
    pub permission_level: u8,
    pub server_simulation_distance: i32,
    pub has_locked_behavior_pack: bool,
    pub has_locked_resource_pack: bool,
    pub is_from_locked_world_template: bool,
    pub is_using_msa_gamertags_only: bool,
    pub is_from_world_template: bool,
    pub is_world_template_option_locked: bool,
    pub is_only_spawning_v1_villagers: bool,
    pub is_disabling_personas: bool,
    pub is_disabling_custom_skins: bool,
    pub emote_chat_muted: bool,
    // TODE BaseGameVersion
    pub game_version: String,
    // TODO: LE
    pub limited_world_width: i32,
    pub limited_world_height: i32,
    pub new_nether: bool,
    pub edu_shared_uri_button_name: String,
    pub edu_shared_uri_link_uri: String,
    pub override_force_experimental_gameplay: Option<bool>,
    pub chat_restriction_level: i8,
    pub disable_player_interactions: bool,
    #[serial(varint)]
    pub server_editor_connection_policy: i32,
    pub allow_anonymous_block_drops_in_editor_worlds: bool,
}
