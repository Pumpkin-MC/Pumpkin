#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_confirm_teleport(&self, player: &Player, confirm_teleport: &SConfirmTeleport) {
        // Vanilla `handleAcceptTeleportPacket`: only the id of the latest
        // teleport counts. Older ids are stale and ignored.
        if confirm_teleport.teleport_id.0 != player.teleport_id_count.load(Ordering::Relaxed) {
            return;
        }
        let invalid = {
            let mut awaiting_teleport = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A newer teleport may have been issued since the id check.
            if confirm_teleport.teleport_id.0 != player.teleport_id_count.load(Ordering::Relaxed)
                || awaiting_teleport
                    .as_ref()
                    .is_some_and(|(id, _)| *id != confirm_teleport.teleport_id)
            {
                return;
            }
            match awaiting_teleport.take() {
                Some((_, position))
                    if !confirm_teleport.position.x.is_nan()
                        && !confirm_teleport.position.y.is_nan()
                        && !confirm_teleport.position.z.is_nan()
                        && confirm_teleport.yaw.is_finite()
                        && confirm_teleport.pitch.is_finite() =>
                {
                    player.get_entity().set_pos(position);
                    player.is_changing_dimension.store(false, Ordering::Relaxed);
                    false
                }
                _ => true,
            }
        };
        if invalid {
            self.try_kick(&TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ));
            return;
        }
        // Vanilla `handlePlayerPositionChange` -> `getChunkSource().move(player)`.
        // Without it the view only follows the next client move, which never comes
        // while the client stands in chunks it does not have.
        // TODO: the rest of `handlePlayerPositionChange` for the packet's position
        if let Some(player) = player.world().get_player_by_uuid(player.gameprofile.id) {
            chunker::update_position(&player);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, atomic::Ordering};

    use arc_swap::ArcSwap;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_protocol::java::client::play::CPlayerPosition;
    use pumpkin_protocol::java::server::play::SConfirmTeleport;
    use pumpkin_protocol::{ConnectionState, codec::var_int::VarInt};
    use pumpkin_util::{
        GameMode,
        math::{vector2::Vector2, vector3::Vector3},
    };
    use uuid::Uuid;

    use crate::{
        data::VanillaData,
        entity::{EntityBase, player::Player},
        net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            java::{JavaClient, pending::PendingConnection},
        },
        server::Server,
        world::{World, chunker},
    };

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

    /// A server with one logged-in Java player. The directory holds the world.
    async fn java_player() -> TestResult<(tempfile::TempDir, Arc<Server>, Arc<World>, Arc<Player>)>
    {
        let directory = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: directory
                .path()
                .join("world")
                .to_string_lossy()
                .into_owned(),
            allow_nether: false,
            allow_end: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = Server::new(
            basic,
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (transport, _peer) = tokio::io::duplex(1 << 20);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            "127.0.0.1:25565".parse()?,
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(&server),
        );
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: "TeleportTest".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
        client.connection_state.store(ConnectionState::Play);
        client.start_outgoing_packet_task();
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Java(client)),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Creative,
        ));
        world.add_player(&player)?;
        Ok((directory, server, world, player))
    }

    fn confirm(player: &Player, teleport_id: i32, position: Vector3<f64>) -> TestResult<()> {
        let ClientPlatform::Java(java) = player.client.as_ref() else {
            return Err("not a Java client".into());
        };
        java.handle_confirm_teleport(
            player,
            &SConfirmTeleport {
                teleport_id: VarInt(teleport_id),
                position,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_teleport_moves_the_view_once_confirmed_without_a_client_move() -> TestResult<()> {
        let (_directory, _server, world, player) = java_player().await?;
        player.get_entity().set_pos(Vector3::new(0.5, 100.0, 0.5));
        chunker::update_position(&player);
        assert_eq!(player.watched_section.load().center, Vector2::new(0, 0));

        // `/tp 1000 100 1000`: chunks there were never sent, so the client cannot move.
        let target = Vector3::new(1000.5, 100.0, 1000.5);
        player.teleport(target, None, None, world);
        assert_eq!(player.watched_section.load().center, Vector2::new(0, 0));

        confirm(
            &player,
            player.teleport_id_count.load(Ordering::Relaxed),
            target,
        )?;
        assert!(player.awaiting_teleport.lock().unwrap().is_none());
        assert_eq!(player.watched_section.load().center, Vector2::new(62, 62));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_teleport_overtaken_by_a_newer_one_resends_the_newer_one() -> TestResult<()> {
        let (_directory, _server, _world, player) = java_player().await?;
        let older = Vector3::new(10.5, 100.0, 10.5);
        let newer = Vector3::new(20.5, 100.0, 20.5);

        // The newer teleport starts and queues its packet before the older one's goes out.
        let older_id = player.start_teleport(older);
        let newer_id = player.start_teleport(newer);
        player.send_teleport_packet(&CPlayerPosition::new(
            newer_id.into(),
            newer,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            0.0,
            Vec::new(),
        ));
        player.send_teleport_packet(&CPlayerPosition::new(
            older_id.into(),
            older,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            0.0,
            Vec::new(),
        ));

        // The client ends at the older position after `newer_id`, so that confirmation
        // must not end the teleport. The resend after it does.
        let resent_id = player.teleport_id_count.load(Ordering::Relaxed);
        assert_ne!(resent_id, newer_id);
        confirm(&player, newer_id, older)?;
        assert!(player.awaiting_teleport.lock().unwrap().is_some());
        confirm(&player, resent_id, newer)?;
        assert!(player.awaiting_teleport.lock().unwrap().is_none());
        assert_eq!(player.get_entity().pos.load(), newer);
        Ok(())
    }
}
