use super::{OutgoingChatMessage, PlayerChatMessage};
use crate::net::java::play::ChatError;
use crate::{
    entity::{
        EntityBase,
        player::{Player, SpamType},
    },
    net::ClientPlatform,
    plugin::player::{
        AsyncPlayerChatEvent, PlayerChatEvent, PlayerChatRenderEvent, PlayerChatViewerEvent,
        PlayerCommandPreprocessEvent,
    },
    server::{Server, seasonal_events},
};
use pumpkin_data::world::RAW;
use pumpkin_protocol::{bedrock::server::text::SText, java::server::play::SChatMessage};
use pumpkin_util::text::TextComponent;
use rustc_hash::FxHashMap;
use std::sync::Arc;

pub enum ChatSource<'a> {
    Java(&'a SChatMessage<'a>),
    Bedrock(Option<String>),
    Plugin,
}

enum Delivery {
    Java(OutgoingChatMessage),
    Bedrock(Option<SText<'static>>),
}

tokio::task_local! { static IN_CHAT: (); }

pub fn validate_text(message: &str) -> Result<(), ChatError> {
    if message.encode_utf16().nth(256).is_some() {
        return Err(ChatError::OversizedMessage);
    }
    if message.chars().any(|c| c == '§' || c < ' ' || c == '\x7F') {
        return Err(ChatError::IllegalCharacters);
    }
    Ok(())
}

impl Server {
    /// Intersects a plugin selection with live sessions, dropping duplicates and stale handles.
    #[must_use]
    pub fn online_audience(&self, selection: Option<Vec<Arc<Player>>>) -> Vec<Arc<Player>> {
        let mut online = self.player_list();
        if let Some(selection) = selection {
            let selected: FxHashMap<_, _> = selection
                .into_iter()
                .map(|p| (p.gameprofile.id, p))
                .collect();
            online.retain(|p| {
                selected
                    .get(&p.gameprofile.id)
                    .is_some_and(|other| Arc::ptr_eq(p, other))
            });
        }
        online
    }

    /// Sends unsigned plugin chat through player moderation, or preprocesses a slash command.
    pub async fn chat_as_player(
        self: &Arc<Self>,
        player: &Arc<Player>,
        message: &str,
    ) -> Result<(), &'static str> {
        if IN_CHAT.try_with(|()| ()).is_ok() {
            return Err("Cannot send player chat recursively");
        }
        validate_text(message).map_err(|_| "Invalid player chat message")?;
        if let Some(command) = message.strip_prefix('/') {
            self.run_player_command(player, command).await;
        } else {
            self.send_player_chat(player, message, ChatSource::Plugin)
                .await;
        }
        Ok(())
    }

    pub(crate) async fn run_player_command(self: &Arc<Self>, player: &Arc<Player>, command: &str) {
        player.update_last_action_time();
        if player.check_chat_spam(self, SpamType::Command) {
            return;
        }
        IN_CHAT
            .scope((), async {
                let event = self
                    .plugin_manager
                    .fire(
                        self,
                        PlayerCommandPreprocessEvent::new(player.clone(), command.into()),
                    )
                    .await;
                if event.cancelled {
                    return;
                }
                self.command_dispatcher
                    .load()
                    .handle_command(&player.get_command_source(self), &event.command);
                if self.advanced_config.commands.log_console {
                    tracing::info!(
                        "Player ({}): executed command /{}",
                        player.gameprofile.name,
                        event.command
                    );
                }
            })
            .await;
    }

    pub(crate) async fn send_player_chat(
        self: &Arc<Self>,
        player: &Arc<Player>,
        original: &str,
        source: ChatSource<'_>,
    ) {
        if player.check_chat_spam(self, SpamType::Chat) {
            return;
        }
        IN_CHAT
            .scope((), self.dispatch_chat(player, original, source))
            .await;
    }

    async fn legacy_chat_format(
        self: &Arc<Self>,
        player: &Arc<Player>,
        display_name: &TextComponent,
        text: String,
    ) -> Option<(String, Option<TextComponent>)> {
        if !self.plugin_manager.has_handlers::<AsyncPlayerChatEvent>() {
            return Some((text, None));
        }
        let default = decorate(
            &self.advanced_config.chat.format,
            display_name,
            &TextComponent::text(text.clone()),
        );
        let event = self
            .plugin_manager
            .fire(
                self,
                AsyncPlayerChatEvent {
                    player: player.clone(),
                    message: text,
                    format: default.clone(),
                    cancelled: false,
                },
            )
            .await;
        if event.cancelled {
            return None;
        }
        Some((
            event.message,
            (event.format != default).then_some(event.format),
        ))
    }

    async fn dispatch_chat(
        self: &Arc<Self>,
        player: &Arc<Player>,
        original: &str,
        source: ChatSource<'_>,
    ) {
        let packet = match source {
            ChatSource::Java(packet) => Some(packet),
            _ => None,
        };
        let signed = packet
            .filter(|_| self.basic_config.allow_chat_reports)
            .map(|packet| PlayerChatMessage::signed(player, packet));
        let signature = packet.and_then(|p| p.signature).map(<[u8]>::to_vec);
        let event = self
            .plugin_manager
            .fire(
                self,
                PlayerChatEvent::new(
                    player.clone(),
                    original.into(),
                    self.player_list(),
                    signature.clone(),
                ),
            )
            .await;
        if event.cancelled {
            return;
        }
        let display_name = player.get_display_name();
        let format = &self.advanced_config.chat.format;
        let Some((text, custom)) = self
            .legacy_chat_format(player, &display_name, event.message)
            .await
        else {
            return;
        };
        let text =
            seasonal_events::modify_chat_message(&text, &self.advanced_config).unwrap_or(text);
        let message = TextComponent::text(text.clone());
        let mut native_bedrock = matches!(source, ChatSource::Bedrock(_))
            && custom.is_none()
            && *format == pumpkin_config::ChatConfig::default().format;
        let rendered = custom.unwrap_or_else(|| decorate(format, &display_name, &message));
        let mut chat = PlayerChatRenderEvent {
            player: player.clone(),
            original_message: TextComponent::text(original.to_owned()),
            signature,
            timestamp: packet.map_or(0, |p| p.timestamp),
            salt: packet.map_or(0, |p| p.salt),
            message,
            display_name,
            rendered,
            recipients: event.recipients,
            cancelled: false,
        };
        if self.plugin_manager.has_handlers::<PlayerChatRenderEvent>() {
            let (message, display_name, rendered) = (
                chat.message.clone(),
                chat.display_name.clone(),
                chat.rendered.clone(),
            );
            chat = self.plugin_manager.fire(self, chat).await;
            if chat.cancelled {
                return;
            }
            let changed = chat.message != message || chat.display_name != display_name;
            native_bedrock &= !changed && chat.rendered == rendered;
            if chat.rendered == rendered && changed {
                chat.rendered = decorate(format, &chat.display_name, &chat.message);
            }
        }
        tracing::info!(
            "<chat> {}: {}",
            player.gameprofile.name,
            chat.message.clone().get_text()
        );
        let delivery = if let ChatSource::Bedrock(filtered) = source {
            let packet = native_bedrock.then(|| {
                SText::chat_with_xuid(
                    text,
                    chat.display_name.clone().get_text(),
                    String::new(),
                    filtered.filter(|_| chat.original_message == chat.message),
                )
            });
            Delivery::Bedrock(packet)
        } else {
            Delivery::Java(OutgoingChatMessage::create(
                signed
                    .unwrap_or_else(|| PlayerChatMessage::system(text))
                    .with_unsigned_content(chat.rendered.clone()),
            ))
        };
        self.deliver_chat(player, chat, delivery).await;
    }

    async fn deliver_chat(
        self: &Arc<Self>,
        sender: &Arc<Player>,
        chat: PlayerChatRenderEvent,
        delivery: Delivery,
    ) {
        let viewers = self.plugin_manager.has_handlers::<PlayerChatViewerEvent>();
        for player in self.online_audience(Some(chat.recipients)) {
            let mut rendered = &chat.rendered;
            let event;
            if viewers {
                event = self
                    .plugin_manager
                    .fire(
                        self,
                        PlayerChatViewerEvent {
                            player: sender.clone(),
                            viewer: player.clone(),
                            original_message: chat.original_message.clone(),
                            display_name: chat.display_name.clone(),
                            message: chat.message.clone(),
                            rendered: rendered.clone(),
                            cancelled: false,
                        },
                    )
                    .await;
                if event.cancelled {
                    continue;
                }
                rendered = &event.rendered;
            }
            if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                if let Delivery::Bedrock(Some(packet)) = &delivery
                    && rendered == &chat.rendered
                {
                    client.try_enqueue_client_packet(packet);
                } else {
                    player.send_system_message(rendered);
                }
            } else if let Delivery::Java(common) = &delivery {
                let personal;
                let outgoing = if rendered == &chat.rendered {
                    common
                } else {
                    personal = match common {
                        OutgoingChatMessage::Player { message } => OutgoingChatMessage::Player {
                            message: message.clone().with_unsigned_content(rendered.clone()),
                        },
                        OutgoingChatMessage::Disguised { .. } => OutgoingChatMessage::Disguised {
                            content: rendered.clone(),
                        },
                    };
                    &personal
                };
                outgoing.send_to_player(
                    &player,
                    player.is_text_filtering_enabled(),
                    (RAW + 1).into(),
                    &TextComponent::empty(),
                    None,
                );
            } else {
                player.send_system_message(rendered);
            }
        }
    }
}

fn decorate(mut format: &str, name: &TextComponent, message: &TextComponent) -> TextComponent {
    let mut result = TextComponent::empty();
    while let Some((index, token, component)) = [("{DISPLAYNAME}", name), ("{MESSAGE}", message)]
        .into_iter()
        .filter_map(|(key, value)| format.find(key).map(|index| (index, key, value)))
        .min_by_key(|v| v.0)
    {
        if index > 0 {
            result = result.add_child(TextComponent::text(format[..index].replace('&', "§")));
        }
        result = result.add_child(component.clone());
        format = &format[index + token.len()..];
    }
    if !format.is_empty() {
        result = result.add_child(TextComponent::text(format.replace('&', "§")));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{PlayerChatMessage, TextComponent, decorate};

    #[test]
    fn decoration_preserves_components_and_never_interprets_inserted_tokens() {
        let name = TextComponent::text("{MESSAGE}").bold();
        let text = TextComponent::text("&aHello").italic();
        let result = decorate("{DISPLAYNAME} &7{MESSAGE}", &name, &text);
        assert_eq!(result.0.extra[0], name.0);
        assert_eq!(result.0.extra[2], text.0);
        assert_eq!(result.get_text(), "{MESSAGE} §7&aHello");
    }

    #[test]
    fn unsigned_formatting_preserves_signed_text_and_signature() {
        let rendered = TextComponent::text("hello")
            .bold()
            .add_child(TextComponent::text("!"));
        let mut message = PlayerChatMessage::unsigned(uuid::Uuid::new_v4(), "hello".into());
        message.signature = Some(Box::from([5; 256]));
        let message = message.with_unsigned_content(rendered.clone());
        assert_eq!(message.decorated_content(), rendered);
        assert_eq!(message.signed_content(), "hello");
        assert_eq!(message.signature.as_deref(), Some([5; 256].as_slice()));
    }
}
