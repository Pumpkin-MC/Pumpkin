use crate::pumpkin::plugin::advancement::{
    AdvancementDisplay as WitAdvancementDisplay, AdvancementInfo as WitAdvancementInfo,
    FrameType as WitFrameType,
};
use crate::state::PluginHostState;
use pumpkin_data::advancement_data::FrameType;
use pumpkin_data::advancement_definition::AdvancementDefinition as Advancement;
use std::sync::Arc;

#[must_use]
pub fn find_advancement(
    server: &pumpkin_core::server::Server,
    id: &str,
) -> Option<Arc<Advancement>> {
    let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
    server.advancement_manager.get(&id)
}

pub fn find_player_advancement(
    player: &pumpkin_core::entity::player::Player,
    id: &str,
) -> Option<Arc<Advancement>> {
    let server = player.world().server.upgrade()?;
    find_advancement(&server, id)
}

#[must_use]
pub const fn to_wasm_frame_type(frame: FrameType) -> WitFrameType {
    match frame {
        FrameType::Task => WitFrameType::Task,
        FrameType::Challenge => WitFrameType::Challenge,
        FrameType::Goal => WitFrameType::Goal,
    }
}

pub fn to_wasm_advancement_info(
    state: &mut PluginHostState,
    advancement: &Advancement,
) -> wasmtime::Result<WitAdvancementInfo> {
    let display = if let Some(disp) = &advancement.display {
        let title = state.add(disp.title.clone())?;
        let description = state.add(disp.description.clone())?;
        Some(WitAdvancementDisplay {
            title,
            description,
            frame: to_wasm_frame_type(disp.frame),
            show_toast: disp.show_toast,
            hidden: disp.hidden,
            announce_to_chat: disp.announce_to_chat,
            background: disp.background.as_ref().map(ToString::to_string),
            x: advancement.position.0,
            y: advancement.position.1,
        })
    } else {
        None
    };

    Ok(WitAdvancementInfo {
        id: advancement.id.to_string(),
        parent_id: advancement.parent.as_ref().map(ToString::to_string),
        criteria: advancement
            .criteria
            .keys()
            .map(ToString::to_string)
            .collect(),
        display,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pumpkin::plugin::player::{HostPlayer, Player as WitPlayer};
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
    use wasmtime::component::Resource;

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
        let mut host = PluginHostState::new();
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
            handles.push(host.add::<WitPlayer>(player)?);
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
        let a = || Resource::new_borrow(handles[0].rep());
        let b = || Resource::new_borrow(handles[1].rep());
        let grant = "advancement grant PhaseSevenA only minecraft:story/root";
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(host.has_advancement(a(), id.into())?);
        assert!(!host.has_advancement(b(), id.into())?);
        assert!(dispatcher.execute_input(grant, &source).is_err());
        assert!(!host.revoke_advancement_criterion(a(), id.into(), "missing".into())?);
        assert!(host.has_advancement(a(), id.into())?);
        assert!(host.revoke_advancement_criterion(a(), id.into(), "crafting_table".into())?);
        let progress = host
            .get_advancement_progress(a(), id.into())?
            .ok_or("missing progress")?;
        assert!(!progress.done);
        assert!(progress.awarded_criteria.is_empty());
        assert_eq!(progress.remaining_criteria, ["crafting_table"]);
        assert!(!host.revoke_advancement(a(), id.into())?);
        let grant = "advancement grant PhaseSevenB only minecraft:story/root crafting_table";
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(host.has_advancement(b(), id.into())?);
        assert!(!host.has_advancement(a(), id.into())?);
        assert!(host.revoke_advancement(b(), id.into())?);
        assert!(!host.has_advancement(b(), id.into())?);
        let revoke = "advancement revoke PhaseSevenB only minecraft:story/root";
        assert!(dispatcher.execute_input(revoke, &source).is_err());
        assert!(dispatcher.execute_input(grant, &source).is_ok());
        assert!(dispatcher.execute_input(revoke, &source).is_ok());
        assert!(!host.has_advancement(b(), id.into())?);
        assert!(host.get_completed_advancements(b())?.is_empty());
        assert!(
            host.get_advancement_progress(a(), "example:missing".into())?
                .is_none()
        );
        assert!(!host.revoke_advancement(a(), "invalid identifier".into())?);
        assert!(
            host.has_advancement(Resource::new_borrow(u32::MAX), id.into())
                .is_err()
        );
        Ok(())
    }
}
