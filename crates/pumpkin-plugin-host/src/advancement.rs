use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

/// Frame type for an advancement.
#[api]
pub enum FrameType {
    Task,
    Challenge,
    Goal,
}

/// Display information for an advancement.
#[api]
pub struct AdvancementDisplay {
    pub title: TextComponent,
    pub description: TextComponent,
    pub frame: FrameType,
    pub show_toast: bool,
    pub hidden: bool,
    pub announce_to_chat: bool,
    pub background: Option<String>,
    pub x: f32,
    pub y: f32,
}

/// Detailed information about an advancement.
#[api]
pub struct AdvancementInfo {
    pub id: String,
    pub parent_id: Option<String>,
    pub criteria: Vec<String>,
    pub display: Option<AdvancementDisplay>,
}

/// Represents progress of an advancement for a player.
#[api]
pub struct AdvancementProgress {
    pub advancement_id: String,
    pub done: bool,
    pub awarded_criteria: Vec<String>,
    pub remaining_criteria: Vec<String>,
}

impl From<pumpkin_data::advancement_data::FrameType> for FrameType {
    fn from(frame: pumpkin_data::advancement_data::FrameType) -> Self {
        use pumpkin_data::advancement_data::FrameType as Data;
        match frame {
            Data::Task => Self::Task,
            Data::Challenge => Self::Challenge,
            Data::Goal => Self::Goal,
        }
    }
}

impl From<&pumpkin_data::advancement_definition::AdvancementDefinition> for AdvancementInfo {
    fn from(advancement: &pumpkin_data::advancement_definition::AdvancementDefinition) -> Self {
        Self {
            id: advancement.id.to_string(),
            parent_id: advancement.parent.as_ref().map(ToString::to_string),
            criteria: advancement
                .criteria
                .keys()
                .map(ToString::to_string)
                .collect(),
            display: advancement
                .display
                .as_ref()
                .map(|display| AdvancementDisplay {
                    title: display.title.clone(),
                    description: display.description.clone(),
                    frame: display.frame.into(),
                    show_toast: display.show_toast,
                    hidden: display.hidden,
                    announce_to_chat: display.announce_to_chat,
                    background: display.background.as_ref().map(ToString::to_string),
                    x: advancement.position.0,
                    y: advancement.position.1,
                }),
        }
    }
}

#[must_use]
pub fn find_advancement(
    server: &pumpkin_core::server::Server,
    id: &str,
) -> Option<std::sync::Arc<pumpkin_data::advancement_definition::AdvancementDefinition>> {
    let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
    server.advancement_manager.get(&id)
}

#[cfg(test)]
mod tests {
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_core::{
        command::{CommandSender, context::command_source::CommandSource},
        data::VanillaData,
        entity::player::Player,
        net::{ClientPlatform, GameProfile, PlayerConfig, SimulatedPlayerClient},
        server::Server,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_util::text::TextComponent;
    use std::sync::Arc;

    #[tokio::test]
    async fn advancement_commands_and_host_operations_share_player_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.update_checker.enabled = false;
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut handles = Vec::new();
        for name in ["PhaseSevenA", "PhaseSevenB"] {
            let player = Arc::new(Player::new(
                Arc::new(ClientPlatform::SimulatedPlayer(
                    SimulatedPlayerClient::default(),
                )),
                GameProfile {
                    id: uuid::Uuid::new_v4(),
                    name: name.into(),
                    properties: Arc::new(Vec::new()).into(),
                    profile_actions: None,
                },
                PlayerConfig::default(),
                &world,
                pumpkin_util::GameMode::Survival,
            ));
            world.add_player(&player)?;
            handles.push(crate::player::Player(player));
        }
        let source = CommandSource::new(
            CommandSender::Console,
            world,
            None,
            Vector3::default(),
            Vector2::default(),
            "Server".into(),
            TextComponent::empty(),
            server.clone(),
        )
        .with_silent();
        let dispatcher = server.command_dispatcher.load();
        let id = "minecraft:story/root";
        let a = &handles[0];
        let b = &handles[1];
        let grant = "advancement grant PhaseSevenA only minecraft:story/root";
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(a.has_advancement(id));
        assert!(!b.has_advancement(id));
        assert!(dispatcher.execute_input(grant, &source).is_err());
        assert!(!a.revoke_advancement_criterion(id, "missing"));
        assert!(a.has_advancement(id));
        assert!(a.revoke_advancement_criterion(id, "crafting_table"));
        let progress = a.get_advancement_progress(id).ok_or("missing progress")?;
        assert!(!progress.done);
        assert!(progress.awarded_criteria.is_empty());
        assert_eq!(progress.remaining_criteria, ["crafting_table"]);
        assert!(!a.revoke_advancement(id));
        let grant = "advancement grant PhaseSevenB only minecraft:story/root crafting_table";
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(b.has_advancement(id));
        assert!(!a.has_advancement(id));
        assert!(b.revoke_advancement(id));
        assert!(!b.has_advancement(id));
        let revoke = "advancement revoke PhaseSevenB only minecraft:story/root";
        assert!(dispatcher.execute_input(revoke, &source).is_err());
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(dispatcher.execute_input(revoke, &source).is_ok());
        assert!(!b.has_advancement(id));
        assert!(b.get_completed_advancements().is_empty());
        assert!(a.get_advancement_progress("example:missing").is_none());
        assert!(!a.revoke_advancement("invalid identifier"));
        Ok(())
    }
}
