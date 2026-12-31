#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub async fn handle_chat_message(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        packet: BText<'_>,
    ) {
        player.update_last_action_time();
        if player.check_chat_spam(server, crate::entity::player::SpamType::Chat) {
            return;
        }
        let gameprofile = &player.gameprofile;

        send_cancellable! {{
            server;
            PlayerChatEvent::new(player.clone(), packet.body.into_message().into_owned(), vec![], None);

            'after: {
                info!("<chat> {}: {}", gameprofile.name, event.message);

                let config = &server.advanced_config;

                let message = match seasonal_events::modify_chat_message(&event.message, config) {
                    Some(m) => m,
                    None => event.message.clone(),
                };

                let decorated_message = TextComponent::chat_decorated(
                    &config.chat.format,
                    &gameprofile.name,
                    &message,
                );

                // TODO: Implement secure signing for Bedrock chat.
                let je_packet = CSystemChatMessage::new(&decorated_message, false);
                let be_packet = BText::chat_with_xuid(
                    message,
                    gameprofile.name.clone(),
                    String::new(),
                    packet.filtered_message.map(std::borrow::Cow::into_owned),
                );

                server.broadcast_editioned(&je_packet, &be_packet);
            }
        }}
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::TestServer;
    use std::sync::Arc;

    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{
        bedrock::{
            packets::bidi::{BText, TextPacketBody},
            types::TextPacketTypeAuthorAndMessage,
        },
        codec::var_uint::VarUInt,
        packet::Packet,
        serial::PacketRead,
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
        server::Server,
    };

    #[expect(clippy::too_many_lines)]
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
        let packet = BText::chat_with_xuid(message.into(), "Sender".into(), "12345".into(), None);
        sender_client
            .handle_chat_message(&server, sender, packet)
            .await;

        let packets = test_packets(recipient).await;
        let [packet] = packets.as_slice() else {
            return Err(format!("expected one Bedrock chat packet, got {}", packets.len()).into());
        };
        let mut payload = packet.as_ref();
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, BText::PACKET_ID);
        let received = BText::read(&mut payload)?;
        assert_eq!(
            received.body,
            TextPacketBody::AuthorAndMessage {
                r#type: TextPacketTypeAuthorAndMessage::Chat,
                player_name: "Sender".into(),
                message: message.into(),
            }
        );
        assert!(received.senders_xuid.is_empty());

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
        assert_eq!(VarUInt::read(&mut payload)?.0 as i32, BText::PACKET_ID);
        assert_eq!(BText::read(&mut payload)?.body.into_message(), message);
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
