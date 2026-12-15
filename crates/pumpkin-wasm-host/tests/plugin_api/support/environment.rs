use pumpkin_config::{AdvancedConfiguration, BasicConfiguration};
use std::path::Path;

#[must_use]
pub fn basic(world: &Path) -> BasicConfiguration {
    BasicConfiguration {
        default_level_name: world.to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        allow_chat_reports: false,
        ..Default::default()
    }
}

#[must_use]
pub fn advanced() -> AdvancedConfiguration {
    let mut config = AdvancedConfiguration::default();
    config.networking.java.online_mode = false;
    config.networking.java.encryption = false;
    config.networking.bedrock.enabled = false;
    config.networking.bedrock.online_mode = false;
    config.networking.bedrock.authentication.enabled = false;
    config.player_data.save_player_data = false;
    config.world.chunk_io_threads = 1;
    config
}
