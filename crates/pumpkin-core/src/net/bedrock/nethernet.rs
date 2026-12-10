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
pub use session::NetherNetSession;

#[cfg(test)]
mod scoreboard_tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::Arc;

    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_protocol::bedrock::client::remove_objective::CRemoveObjective;
    use pumpkin_protocol::bedrock::client::set_display_objective::CSetDisplayObjective;
    use pumpkin_protocol::bedrock::client::set_score::CSetScore;
    use pumpkin_protocol::bedrock::server::set_local_player_as_initialized::SSetLocalPlayerAsInitialized;
    use pumpkin_protocol::codec::{var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong};
    use pumpkin_protocol::packet::Packet;
    use pumpkin_protocol::serial::PacketRead;
    use pumpkin_util::GameMode;
    use webrtc::peer_connection::{PeerConnectionBuilder, PeerConnectionEventHandler};

    use super::NetherNetSession;
    use crate::command::CommandSender;
    use crate::data::VanillaData;
    use crate::entity::player::Player;
    use crate::net::bedrock::{BedrockClient, OutgoingPacket};
    use crate::net::{ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig};
    use crate::server::Server;
    use crate::world::scoreboard::{BedrockScoreboardBuilder, BedrockSortOrder};

    struct TestPeerHandler;

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for TestPeerHandler {}

    async fn test_client(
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
        run("scoreboard objectives setdisplay sidebar")?;
        run("scoreboard objectives setdisplay list kills")?;
        assert_private_scoreboard_reset(&player, &mut queue)?;
        client.session.close().await;
        world.level.shutdown().await;
        Ok(())
    }
}
