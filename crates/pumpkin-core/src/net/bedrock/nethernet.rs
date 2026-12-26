pub mod discovery;
mod endpoint;
mod ice_router;
pub mod ice_socket;
mod identity;
mod peer;
mod session;
mod state;

pub use endpoint::NetherNetListener;
pub use ice_socket::IceSocket;
pub use identity::load_or_create_identity_key;
pub(crate) use session::MAX_FRAME_SIZE;
pub use session::NetherNetSession;

#[cfg(test)]
pub(crate) use scoreboard_tests::test_client;

#[cfg(test)]
pub(crate) async fn test_packets(client: &super::BedrockClient) -> Vec<bytes::Bytes> {
    let mut packets = Vec::new();
    let mut guard = client.outgoing_packet_queue_recv.lock().await;
    let queue = guard.as_mut().unwrap();
    while let Ok(packet) = queue.try_recv() {
        packets.push(packet.data);
    }
    packets
}

#[cfg(test)]
mod scoreboard_tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::Arc;
    use std::time::Duration;

    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_protocol::bedrock::client::disconnect::CDisconnect;
    use pumpkin_protocol::bedrock::client::remove_objective::CRemoveObjective;
    use pumpkin_protocol::bedrock::client::set_display_objective::CSetDisplayObjective;
    use pumpkin_protocol::bedrock::client::set_score::CSetScore;
    use pumpkin_protocol::bedrock::server::set_local_player_as_initialized::SSetLocalPlayerAsInitialized;
    use pumpkin_protocol::codec::{
        var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong,
    };
    use pumpkin_protocol::packet::Packet;
    use pumpkin_protocol::serial::PacketRead;
    use pumpkin_util::GameMode;
    use webrtc::peer_connection::{PeerConnectionBuilder, PeerConnectionEventHandler};

    use super::NetherNetSession;
    use crate::command::CommandSender;
    use crate::data::VanillaData;
    use crate::entity::player::Player;
    use crate::net::bedrock::{BedrockClient, OutgoingPacket, scope_packet_writer};
    use crate::net::{
        ClientPlatform, DisconnectReason, GameProfile, PacketRateLimiter, PlayerConfig,
    };
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::scoreboard::{
        BedrockDisplaySlot, BedrockScoreboardBuilder, BedrockSortOrder, ScoreboardObjective,
    };
    use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
    use pumpkin_protocol::java::client::play::RenderType;
    use pumpkin_util::text::TextComponent;

    struct TestPeerHandler;

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for TestPeerHandler {}

    struct InspectScoreboard(tokio::sync::mpsc::UnboundedSender<bool>);

    impl EventRwHandler<PacketSentEvent> for InspectScoreboard {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let private = event
                    .player
                    .as_bedrock()
                    .and_then(|player| player.get_scoreboard())
                    .is_some();
                let world = event.player.world();
                let shared = world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = self
                    .0
                    .send(!private && shared.get_objective("kills").is_some());
            })
        }
    }

    pub async fn test_client(
        server: &Arc<Server>,
    ) -> Result<Arc<BedrockClient>, Box<dyn std::error::Error>> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let peer = Box::pin(
            PeerConnectionBuilder::new()
                .with_udp_addrs(vec![address])
                .with_handler(Arc::new(TestPeerHandler))
                .build(),
        )
        .await?;
        let (incoming, _) = tokio::sync::mpsc::channel(1);
        let session = Arc::new(NetherNetSession::new(
            Arc::new(peer),
            None,
            address,
            incoming,
        ));
        Ok(Arc::new(BedrockClient::new(
            1,
            session,
            address,
            Arc::default(),
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(server),
        )))
    }

    #[tokio::test]
    async fn scoreboard_callback_kick_waits_for_its_disconnect_to_be_written()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = Server::new(
            BasicConfiguration {
                default_level_name: folder.path().to_string_lossy().into_owned(),
                allow_nether: false,
                allow_end: false,
                ..Default::default()
            },
            AdvancedConfiguration::default(),
            TelemetryConfig::default(),
            VanillaData::default(),
            Vec::new(),
        )
        .await?;
        for reentrant in [false, true] {
            let client = test_client(&server).await?;
            let mut queue = client
                .outgoing_packet_queue_recv
                .lock()
                .await
                .take()
                .ok_or("an outgoing packet queue")?;
            let callback = client.writer_callback.lock().await;
            let kick = client.kick(DisconnectReason::Kicked, "Scoreboard test".into());
            let mut kick = std::pin::pin!(kick);
            let disconnect = async {
                let packet = tokio::time::timeout(Duration::from_secs(5), queue.recv())
                    .await?
                    .ok_or("a queued disconnect")?;
                assert!(!client.is_closed());
                let mut payload = packet.data.as_ref();
                assert_eq!(
                    VarUInt::read(&mut payload)?.0,
                    CDisconnect::PACKET_ID as u32
                );
                assert_eq!(
                    VarInt::read(&mut payload)?.0,
                    DisconnectReason::Kicked as i32
                );
                assert!(!bool::read(&mut payload)?);
                assert_eq!(String::read(&mut payload)?, "Scoreboard test");
                Ok::<_, Box<dyn std::error::Error>>(
                    packet.completion.ok_or("disconnect write completion")?,
                )
            };
            let written = if reentrant {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    scope_packet_writer(client.writer_id, &mut kick),
                )
                .await?;
                assert!(!client.is_closed());
                drop(callback);
                disconnect.await?
            } else {
                let written = tokio::select! {
                    () = &mut kick => return Err("kick finished before the disconnect was written".into()),
                    result = disconnect => result?,
                };
                assert!(futures::poll!(&mut kick).is_pending());
                drop(callback);
                written
            };
            written
                .send(())
                .map_err(|()| "kick dropped write completion")?;
            if !reentrant {
                kick.await;
            }
            tokio::time::timeout(Duration::from_secs(5), client.await_close_interrupt()).await?;
            client.await_tasks().await;
        }
        for world in server.worlds.load().iter() {
            world.level.shutdown().await;
        }
        Ok(())
    }

    fn read_kills_score(mut payload: &[u8]) -> Result<(i64, i32), std::io::Error> {
        assert_eq!(VarUInt::read(&mut payload)?.0, 1);
        assert_eq!(VarUInt::read(&mut payload)?.0, 3);
        assert_eq!(String::read(&mut payload)?, "changefakeplayer");
        let id = VarLong::read(&mut payload)?.0;
        assert_eq!(String::read(&mut payload)?, "kills");
        let value = i32::read(&mut payload)?;
        assert_eq!(String::read(&mut payload)?, "Steve");
        Ok((id, value))
    }

    fn assert_private_scoreboard_reset(
        player: &Player,
        queue: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bedrock = player.as_bedrock().ok_or("a Bedrock client")?;
        let private = BedrockScoreboardBuilder::new()
            .objective("private", "Private", BedrockSortOrder::Ascending)
            .build();
        bedrock.set_scoreboard(Some(private));
        let removal = queue.try_recv()?;
        let mut payload = removal.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CRemoveObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "kills");
        let mut sidebar_seen = false;
        while let Ok(packet) = queue.try_recv() {
            let mut payload = packet.data.as_ref();
            if VarUInt::read(&mut payload)?.0 as i32 == CSetDisplayObjective::PACKET_ID
                && String::read(&mut payload)? == "sidebar"
                && String::read(&mut payload)? == "private"
            {
                sidebar_seen = true;
            }
        }
        assert!(sidebar_seen);

        let world = player.world();
        world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_score_value(world.as_ref(), "Steve", "kills", 7);
        assert!(queue.try_recv().is_err());

        player.reset_scoreboard();
        let packet = queue.try_recv()?;
        let mut payload = packet.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CRemoveObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "private");

        let packet = queue.try_recv()?;
        let mut payload = packet.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CSetDisplayObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "list");
        assert_eq!(String::read(&mut payload)?, "kills");
        let score = queue.try_recv()?;
        let mut payload = score.data.as_ref();
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, CSetScore::PACKET_ID);
        assert_eq!(read_kills_score(payload)?.1, 7);
        Ok(())
    }

    fn assert_late_title_is_refreshed(
        world: &crate::world::World,
        queue: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scoreboard.set_display_objective(world, ScoreboardDisplaySlot::BelowName, Some("late"));
        let fallback = queue.try_recv()?;
        let mut payload = fallback.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CSetDisplayObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "belowname");
        assert_eq!(String::read(&mut payload)?, "late");
        assert_eq!(String::read(&mut payload)?, "late");

        scoreboard.add_objective(
            world,
            ScoreboardObjective::new(
                "late",
                TextComponent::text("Late Objective"),
                RenderType::Integer,
                None,
                crate::world::scoreboard::ObjectiveCriterion::Dummy,
            ),
        );
        let removal = queue.try_recv()?;
        let mut payload = removal.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CRemoveObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "late");
        let corrected = queue.try_recv()?;
        let mut payload = corrected.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0 as i32,
            CSetDisplayObjective::PACKET_ID
        );
        assert_eq!(String::read(&mut payload)?, "belowname");
        assert_eq!(String::read(&mut payload)?, "late");
        assert_eq!(String::read(&mut payload)?, "Late Objective");
        Ok(())
    }

    #[tokio::test]
    async fn joining_bedrock_gets_its_sidebar_before_score_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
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
            Vec::new(),
        )
        .await?;
        let world = server
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("an overworld")?;
        let source = CommandSender::Console
            .into_source(&server)
            .with_world(world.clone());
        let run = |input| {
            server
                .command_dispatcher
                .load()
                .execute_input(input, &source)
                .map_err(|error| format!("{input}: {}", error.message.get_text()))
        };
        run("scoreboard objectives add kills dummy")?;
        run("scoreboard objectives setdisplay sidebar kills")?;
        run("scoreboard objectives add hidden dummy")?;
        run("scoreboard players set Steve hidden 30")?;

        let client = test_client(&server).await?;
        let profile = GameProfile {
            id: uuid::Uuid::from_u128(1),
            name: "bedrock".to_owned(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        };
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        let mut queue = client
            .outgoing_packet_queue_recv
            .lock()
            .await
            .take()
            .ok_or("an outgoing packet queue")?;
        run("scoreboard players set Steve kills 5")?;
        assert!(queue.try_recv().is_err());

        client.handle_set_local_player_as_initialized(
            &player,
            &SSetLocalPlayerAsInitialized {
                player_id: VarULong(0),
            },
        );
        let display = queue.try_recv()?;
        let mut payload = display.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0,
            CSetDisplayObjective::PACKET_ID as u32
        );
        assert_eq!(String::read(&mut payload)?, "sidebar");
        assert_eq!(String::read(&mut payload)?, "kills");

        run("scoreboard players set Steve kills 6")?;
        assert_snapshot_and_live_score(&mut queue)?;
        run("scoreboard objectives setdisplay sidebar")?;
        run("scoreboard objectives setdisplay list kills")?;
        while queue.try_recv().is_ok() {}
        assert_private_scoreboard_reset(&player, &mut queue)?;
        assert_late_title_is_refreshed(&world, &mut queue)?;

        assert_callbacks_are_deferred(&server, &client, player, &mut queue).await?;
        assert_staged_display_replays(&server, &world).await?;
        client.session.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    async fn assert_staged_display_replays(
        server: &Arc<Server>,
        world: &Arc<crate::world::World>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let staged_client = test_client(server).await?;
        let staged_player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(staged_client.clone())),
            GameProfile {
                id: uuid::Uuid::from_u128(2),
                name: "staged".to_owned(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(world, &staged_player));
        staged_player
            .as_bedrock()
            .ok_or("a Bedrock player")?
            .set_scoreboard(Some(
                BedrockScoreboardBuilder::new()
                    .display_slot(BedrockDisplaySlot::PlayerList, "staged")
                    .build(),
            ));
        let mut staged_queue = staged_client
            .outgoing_packet_queue_recv
            .lock()
            .await
            .take()
            .ok_or("an outgoing packet queue")?;
        assert!(staged_queue.try_recv().is_err());
        server.initialize_scoreboard(&staged_player);
        staged_queue.try_recv()?;
        let display = staged_queue.try_recv()?;
        let mut payload = display.data.as_ref();
        assert_eq!(
            VarUInt::read(&mut payload)?.0,
            CSetDisplayObjective::PACKET_ID as u32
        );
        assert_eq!(String::read(&mut payload)?, "list");
        assert_eq!(String::read(&mut payload)?, "staged");
        assert_eq!(String::read(&mut payload)?, "staged");
        staged_client.session.close().await;
        Ok(())
    }

    fn assert_snapshot_and_live_score(
        queue: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut scores = Vec::new();
        while let Ok(packet) = queue.try_recv() {
            let mut payload = packet.data.as_ref();
            match VarUInt::read(&mut payload)?.0 as i32 {
                CSetDisplayObjective::PACKET_ID => {
                    return Err("unexpected objective display".into());
                }
                CSetScore::PACKET_ID => {
                    scores.push(read_kills_score(payload)?);
                }
                _ => {}
            }
        }
        let [(snapshot_id, 5), (live_id, 6)] = scores.as_slice() else {
            return Err(format!("expected snapshot and live scores, got {scores:?}").into());
        };
        assert_eq!(snapshot_id, live_id);
        Ok(())
    }

    async fn assert_callbacks_are_deferred(
        server: &Server,
        client: &BedrockClient,
        player: Arc<Player>,
        queue: &mut tokio::sync::mpsc::UnboundedReceiver<OutgoingPacket>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (sent, mut observed) = tokio::sync::mpsc::unbounded_channel();
        server.plugin_manager.register_blocking(
            Arc::new(InspectScoreboard(sent)),
            EventPriority::Normal,
            None,
        );
        let world = player.world();
        client.set_player(player);
        world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_score_value(world.as_ref(), "Steve", "kills", 8);
        assert!(observed.try_recv().is_err());
        let packet = queue.try_recv()?;
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.prepare_queued_packet(&packet),
        )
        .await?;
        assert!(observed.try_recv()?);
        client.clear_player();
        Ok(())
    }
}

#[cfg(test)]
mod admission_tests {
    use std::{collections::HashMap, sync::Arc, time::Duration};

    use tokio::sync::{Mutex, mpsc};
    use webrtc::peer_connection::{PeerConnectionBuilder, PeerConnectionEventHandler};

    use super::NetherNetSession;
    use crate::net::{PacketRateLimiter, bedrock::BedrockClient};
    use pumpkin_protocol::RawPacket;

    #[tokio::test]
    async fn admission_queue_preserves_input_and_releases_senders_on_close()
    -> Result<(), Box<dyn std::error::Error>> {
        struct Handler;
        #[async_trait::async_trait]
        impl PeerConnectionEventHandler for Handler {}

        let _ = rustls::crypto::ring::default_provider().install_default();
        let peer = Box::pin(
            PeerConnectionBuilder::new()
                .with_handler(Arc::new(Handler))
                .with_udp_addrs(vec!["127.0.0.1:0"])
                .build(),
        )
        .await?;
        let (incoming, _sessions) = mpsc::channel(1);
        let address = "127.0.0.1:19132".parse()?;
        let session = Arc::new(NetherNetSession::new(
            Arc::new(peer),
            None,
            address,
            incoming,
        ));
        let client = BedrockClient::new(
            1,
            session,
            address,
            Arc::new(Mutex::new(HashMap::new())),
            PacketRateLimiter::new(false, 0.0, 0.0),
            std::sync::Weak::new(),
        );
        let platform = Arc::new(crate::net::ClientPlatform::Bedrock(Arc::new(client)));
        let client = platform.bedrock().ok_or("No Bedrock client")?;
        let mut receiver = client
            .incoming_game_packet_recv
            .lock()
            .await
            .take()
            .ok_or("No receiver")?;
        let capacity = client.incoming_game_packet_send.capacity();
        let packet = |id| RawPacket {
            id,
            payload: bytes::Bytes::new(),
        };
        for _ in 0..capacity {
            client.handle_game_packet(packet(7)).await?;
        }
        let pending = client.handle_game_packet(packet(8));
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut pending)
                .await
                .is_err()
        );
        assert_eq!(receiver.recv().await.ok_or("No queued input")?.id, 7);
        tokio::time::timeout(Duration::from_secs(1), pending).await??;
        for _ in 1..capacity {
            assert_eq!(receiver.recv().await.ok_or("Lost queued input")?.id, 7);
        }
        assert_eq!(receiver.recv().await.ok_or("Lost pending input")?.id, 8);

        for _ in 0..capacity {
            client.handle_game_packet(packet(7)).await?;
        }
        let pending = client.handle_game_packet(packet(9));
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut pending)
                .await
                .is_err()
        );
        let admission = crate::server::login_admission::LoginAdmission::default();
        let dispatch = admission.open();
        let reply = crate::server::login_admission::PendingLoginAdmission::new(
            admission.defer().ok_or("Missing deferred admission")?,
            &platform,
        );
        assert!(reply.is_pending());
        client.session.close().await;
        // Another login handler is still running: its receiver has not been dropped.
        assert!(!reply.is_pending());
        assert!(!reply.resolve(Ok(())));
        drop(dispatch);
        client.close().await;
        let result = tokio::time::timeout(Duration::from_secs(1), pending).await?;
        assert_eq!(
            result.err().ok_or("Accepted input after close")?.kind(),
            std::io::ErrorKind::Interrupted
        );
        assert_eq!(receiver.len(), capacity);
        Ok(())
    }
}
