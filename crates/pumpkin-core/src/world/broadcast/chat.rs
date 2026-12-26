//! System and player chat messages sent to every player in a `World`.

use crate::entity::player::Player;
use crate::world::World;
use pumpkin_protocol::java::client::play::CDisguisedChatMessage;
use pumpkin_protocol::java::client::play::CSystemChatMessage;
use pumpkin_protocol::{bedrock::server::text::SText, codec::var_int::VarInt};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

impl World {
    pub fn broadcast_system_message(&self, message: &TextComponent, overlay: bool) {
        let je_packet = CSystemChatMessage::new(message, overlay);
        let be_packet =
            Self::component_to_bedrock_text(message, pumpkin_util::translation::Locale::EnUs);
        self.broadcast_editioned(&je_packet, &be_packet);
    }

    pub(crate) fn component_to_bedrock_text(
        message: &TextComponent,
        locale: pumpkin_util::translation::Locale,
    ) -> SText<'static> {
        match &*message.0.content {
            pumpkin_util::text::TextContent::Translate {
                translate,
                bedrock_translate,
                with,
            } => {
                let key = bedrock_translate.as_deref().unwrap_or(translate.as_ref());
                if pumpkin_util::translation::has_bedrock_translation(key) {
                    let parameters = with
                        .iter()
                        .map(pumpkin_util::text::TextComponentBase::to_bedrock_string)
                        .collect();
                    SText::translation(message.0.to_bedrock_translation_message(key), parameters)
                } else {
                    SText::system_message(message.0.to_bedrock_legacy(locale))
                }
            }
            _ => SText::system_message(message.0.to_bedrock_legacy(locale)),
        }
    }

    pub fn broadcast_message(
        &self,
        message: &TextComponent,
        sender_name: &TextComponent,
        chat_type: u8,
        target_name: Option<&TextComponent>,
    ) {
        let be_packet = SText::new(message.clone().get_text(), sender_name.clone().get_text());
        let je_packet =
            CDisguisedChatMessage::new(message, (chat_type + 1).into(), sender_name, target_name);

        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::broadcast_editioned_to(&je_packet, &be_packet, players.iter().chain(credits.iter()));
    }

    pub fn broadcast_chat_message(
        &self,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::send_chat_message_to(
            players.iter().chain(credits.iter()),
            message,
            is_filtered,
            sender_player,
            chat_type,
            sender_name,
            target_name,
        );
    }

    pub(crate) fn send_chat_message_to<'a>(
        players: impl Iterator<Item = &'a Arc<Player>>,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let tracked = crate::net::chat::OutgoingChatMessage::create(message.clone());
        let mut was_fully_filtered = false;

        for player in players {
            let filtered = is_filtered(player);
            tracked.send_to_player(player, filtered, chat_type, sender_name, target_name);
            was_fully_filtered |= filtered && message.is_fully_filtered();
        }

        if was_fully_filtered && let Some(sender) = sender_player {
            let filter_notice =
                TextComponent::translate(pumpkin_data::translation::java::CHAT_FILTERED_FULL, [])
                    .color_named(pumpkin_util::text::color::NamedColor::Red)
                    .italic();
            sender.send_system_message(&filter_notice);
        }
    }
}
