#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub async fn handle_chat_message(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        packet: SText<'_>,
    ) {
        player.update_last_action_time();
        server
            .send_player_chat(
                player,
                &packet.message,
                crate::net::chat::ChatSource::Bedrock(
                    packet.filtered_message.map(std::borrow::Cow::into_owned),
                ),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::TestServer;
    use std::sync::Arc;

    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{
        bedrock::server::text::SText, codec::var_uint::VarUInt, packet::Packet, serial::PacketRead,
    };
    use pumpkin_util::{GameMode, text::TextComponent};
    use uuid::Uuid;

    use crate::{
        data::VanillaData,
        entity::player::Player,
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
            chat::{
                FilterMask, OutgoingChatMessage, PlayerChatMessage, SignedMessageBody,
                SignedMessageLink,
            },
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            player::{
                AsyncPlayerChatEvent, PlayerChatEvent, PlayerChatRenderEvent, PlayerChatViewerEvent,
            },
        },
        server::Server,
    };

    struct Moderate;

    impl EventRwHandler<PlayerChatEvent> for Moderate {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerChatEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(event.recipients.len(), 2);
                assert!(
                    server
                        .chat_as_player(&event.player, "recursive")
                        .await
                        .is_err()
                );
                match event.message.as_str() {
                    "private" => {
                        event.recipients.retain(|p| !Arc::ptr_eq(p, &event.player));
                        event.recipients.extend_from_within(..);
                        event.message = "moderated".into();
                    }
                    "silent" => event.recipients.clear(),
                    "cancel" => event.cancelled = true,
                    _ => {}
                }
            })
        }
    }

    impl EventRwHandler<AsyncPlayerChatEvent> for Moderate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut AsyncPlayerChatEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.message == "moderated" {
                    event.message = "edited".into();
                }
            })
        }
    }

    impl EventRwHandler<PlayerChatRenderEvent> for Moderate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerChatRenderEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.original_message == TextComponent::text("private") {
                    assert_eq!(event.display_name, TextComponent::text("Alias"));
                    assert_eq!(event.message, TextComponent::text("edited"));
                    event.message = TextComponent::text("redacted");
                }
            })
        }
    }

    struct Prefix;

    impl EventRwHandler<PlayerChatRenderEvent> for Prefix {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerChatRenderEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.rendered = TextComponent::text("[shared] ").add_child(event.rendered.clone());
            })
        }
    }

    impl EventRwHandler<PlayerChatViewerEvent> for Moderate {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerChatViewerEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(event.viewer.gameprofile.name, "Recipient");
                let rendered = event.rendered.clone().get_text();
                assert!(rendered.starts_with("[shared] "));
                assert!(rendered.contains("redacted"));
                assert!(!rendered.contains("edited"));
                event.rendered = TextComponent::text("personal");
            })
        }
    }

    async fn check_plugin_chat(
        server: &Arc<Server>,
        sender: &Arc<Player>,
        sender_client: &super::BedrockClient,
        recipient: &super::BedrockClient,
    ) -> Result<(), Box<dyn std::error::Error>> {
        test_packets(sender_client).await;
        let manager = &server.plugin_manager;
        manager.register_blocking::<PlayerChatEvent, _>(
            Arc::new(Moderate),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<AsyncPlayerChatEvent, _>(
            Arc::new(Moderate),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<PlayerChatRenderEvent, _>(
            Arc::new(Moderate),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<PlayerChatRenderEvent, _>(
            Arc::new(Prefix),
            EventPriority::Normal,
            None,
        );
        manager.register_blocking::<PlayerChatViewerEvent, _>(
            Arc::new(Moderate),
            EventPriority::Normal,
            None,
        );
        sender.set_display_name(Some(TextComponent::text("Alias")));
        for text in ["silent", "cancel", "private"] {
            server.chat_as_player(sender, text).await?;
        }
        assert!(test_packets(sender_client).await.is_empty());
        let packets = test_packets(recipient).await;
        assert_eq!(packets.len(), 1);
        let mut payload = packets[0].as_ref();
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, SText::PACKET_ID);
        assert_eq!(SText::read(&mut payload)?.message, "personal");
        Ok(())
    }

    #[tokio::test]
    async fn bedrock_chat_spans_dimensions_with_chat_reports_enabled()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let level_name = folder.path().to_string_lossy().into_owned();
        let server = TestServer::configured(
            folder,
            Server::new(
                BasicConfiguration {
                    default_level_name: level_name,
                    allow_end: false,
                    allow_chat_reports: true,
                    ..Default::default()
                },
                advanced,
                TelemetryConfig::default(),
                VanillaData::default(),
                vec![],
            ),
        )?;

        let mut players = Vec::new();
        for (name, dimension) in [
            ("Sender", Dimension::THE_NETHER),
            ("Recipient", Dimension::OVERWORLD),
        ] {
            let world = server.get_loaded_world(&dimension).ok_or("missing world")?;
            let client = test_client(&server).await?;
            let profile = GameProfile {
                id: Uuid::new_v4(),
                name: name.into(),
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
            players.push((client, player));
        }
        let [(sender_client, sender), (recipient, viewer)] = players.as_slice() else {
            return Err("expected two Bedrock players".into());
        };

        let message = "Bedrock chat across dimensions";
        let packet = SText::chat_with_xuid(message.into(), "Sender".into(), "12345".into(), None);
        sender_client
            .handle_chat_message(&server, sender, packet)
            .await;

        let packets = test_packets(recipient).await;
        let [packet] = packets.as_slice() else {
            return Err(format!("expected one Bedrock chat packet, got {}", packets.len()).into());
        };
        let mut payload = packet.as_ref();
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, SText::PACKET_ID);
        let received = SText::read(&mut payload)?;
        assert_eq!(received.message, message);
        assert_eq!(received.source_name, "Sender");
        assert!(received.xuid.is_empty());

        check_plugin_chat(&server, sender, sender_client, recipient).await?;

        let tracked_before = viewer
            .signature_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_seen_validator
            .tracked_messages_count();
        let signed = OutgoingChatMessage::create(PlayerChatMessage::new(
            SignedMessageLink::new(0, sender.gameprofile.id, Uuid::new_v4()),
            Some(Box::from([1; 256])),
            SignedMessageBody::unsigned(message.into()),
            None,
            FilterMask::PassThrough,
        ));
        signed.send_to_player(
            viewer,
            false,
            (pumpkin_data::world::RAW + 1).into(),
            &TextComponent::text("Sender"),
            None,
        );
        let packets = test_packets(recipient).await;
        assert_eq!(packets.len(), 1);
        let mut payload = packets[0].as_ref();
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, SText::PACKET_ID);
        assert_eq!(SText::read(&mut payload)?.message, message);
        let cache = viewer
            .signature_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(cache.last_seen.as_ref().is_empty());
        assert_eq!(
            cache.last_seen_validator.tracked_messages_count(),
            tracked_before
        );
        Ok(())
    }
}
