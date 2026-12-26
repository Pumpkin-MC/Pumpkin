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
use rustc_hash::FxHashSet;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlayerChatError {
    #[error("Player is no longer connected")]
    PlayerOffline,
    #[error("Player chat message is too long")]
    MessageTooLong,
    #[error("Player chat message contains illegal characters")]
    IllegalCharacters,
    #[error("Cannot send player chat recursively")]
    RecursiveCall,
    #[error("Player chat or command was cancelled")]
    Cancelled,
}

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

#[must_use]
pub fn in_chat_callback() -> bool {
    IN_CHAT.try_with(|()| ()).is_ok()
}

pub async fn scope_chat_callback<F: Future>(future: F) -> F::Output {
    IN_CHAT.scope((), future).await
}

pub fn sync_scope_chat_callback<R>(operation: impl FnOnce() -> R) -> R {
    IN_CHAT.sync_scope((), operation)
}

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
            let selected: FxHashSet<_> = selection.iter().map(Arc::as_ptr).collect();
            online.retain(|player| selected.contains(&Arc::as_ptr(player)));
        }
        online
    }

    /// Sends unsigned plugin chat through player moderation, or preprocesses a slash command.
    pub async fn chat_as_player(
        self: &Arc<Self>,
        player: &Arc<Player>,
        message: &str,
    ) -> Result<(), PlayerChatError> {
        if let Some(command) = self.prepare_plugin_chat(player, message).await? {
            sync_scope_chat_callback(|| self.execute_player_command(player, &command));
        }
        Ok(())
    }

    /// Runs on the blocking pool so synchronous commands can call back into the same plugin.
    pub fn chat_as_player_blocking(
        self: &Arc<Self>,
        player: &Arc<Player>,
        message: &str,
    ) -> Result<(), PlayerChatError> {
        // Leave block_on before dispatching commands that enter the runtime themselves.
        if let Some(command) = self
            .runtime
            .block_on(self.prepare_plugin_chat(player, message))?
        {
            sync_scope_chat_callback(|| self.execute_player_command(player, &command));
        }
        Ok(())
    }

    async fn prepare_plugin_chat(
        self: &Arc<Self>,
        player: &Arc<Player>,
        message: &str,
    ) -> Result<Option<String>, PlayerChatError> {
        if in_chat_callback() {
            return Err(PlayerChatError::RecursiveCall);
        }
        if !self.is_player_list_entry_current(player) {
            return Err(PlayerChatError::PlayerOffline);
        }
        if let Some(command) = message.strip_prefix('/') {
            return self
                .preprocess_player_command(player, command)
                .await
                .map(Some)
                .ok_or(PlayerChatError::Cancelled);
        }
        validate_text(message).map_err(|error| match error {
            ChatError::OversizedMessage => PlayerChatError::MessageTooLong,
            _ => PlayerChatError::IllegalCharacters,
        })?;
        if !self
            .send_player_chat(player, message, ChatSource::Plugin)
            .await
        {
            return Err(PlayerChatError::Cancelled);
        }
        Ok(None)
    }

    pub(crate) async fn run_player_command(self: &Arc<Self>, player: &Arc<Player>, command: &str) {
        player.update_last_action_time();
        if player.check_chat_spam(self, SpamType::Command) {
            return;
        }
        if let Some(command) = self.preprocess_player_command(player, command).await {
            self.execute_player_command(player, &command);
        }
    }

    async fn preprocess_player_command(
        self: &Arc<Self>,
        player: &Arc<Player>,
        command: &str,
    ) -> Option<String> {
        let event = IN_CHAT
            .scope(
                (),
                self.plugin_manager.fire(
                    self,
                    PlayerCommandPreprocessEvent::new(player.clone(), command.into()),
                ),
            )
            .await;
        (!event.cancelled).then_some(event.command)
    }

    fn execute_player_command(self: &Arc<Self>, player: &Arc<Player>, command: &str) {
        self.command_dispatcher
            .load()
            .handle_command_input(&player.get_command_source(self), command);
        if self.advanced_config.commands.log_console {
            tracing::info!(
                "Player ({}): executed command /{}",
                player.gameprofile.name,
                command
            );
        }
    }

    pub(crate) async fn send_player_chat(
        self: &Arc<Self>,
        player: &Arc<Player>,
        original: &str,
        source: ChatSource<'_>,
    ) -> bool {
        if !matches!(source, ChatSource::Plugin) && player.check_chat_spam(self, SpamType::Chat) {
            return false;
        }
        IN_CHAT
            .scope((), self.dispatch_chat(player, original, source))
            .await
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
        let decorate = |message: &str| {
            TextComponent::chat_decorated_components(
                &self.advanced_config.chat.format,
                display_name,
                &TextComponent::text(message.to_owned()),
            )
        };
        let mut default = decorate(&text);
        let mut automatic = true;
        let mut previous = text.clone();
        let event = self
            .plugin_manager
            .fire_with_update(
                self,
                AsyncPlayerChatEvent {
                    player: player.clone(),
                    message: text,
                    format: default.clone(),
                    cancelled: false,
                },
                Some(&mut |chat: &mut AsyncPlayerChatEvent| {
                    automatic &= chat.format == default;
                    if automatic && chat.message != previous {
                        default = decorate(&chat.message);
                        chat.format.clone_from(&default);
                        previous.clone_from(&chat.message);
                    }
                }),
            )
            .await;
        if event.cancelled {
            return None;
        }
        Some((event.message, (!automatic).then_some(event.format)))
    }

    async fn render_chat(
        self: &Arc<Self>,
        chat: PlayerChatRenderEvent,
        mut automatic: bool,
    ) -> Option<(PlayerChatRenderEvent, bool)> {
        if !self.plugin_manager.has_handlers::<PlayerChatRenderEvent>() {
            return Some((chat, true));
        }
        let mut unchanged = true;
        let mut message = chat.message.clone();
        let mut name = chat.display_name.clone();
        let mut rendered = chat.rendered.clone();
        let chat = self
            .plugin_manager
            .fire_with_update(
                self,
                chat,
                Some(&mut |chat: &mut PlayerChatRenderEvent| {
                    let changed = chat.message != message || chat.display_name != name;
                    automatic &= chat.rendered == rendered;
                    unchanged &= automatic && !changed;
                    if automatic && changed {
                        chat.rendered = TextComponent::chat_decorated_components(
                            &self.advanced_config.chat.format,
                            &chat.display_name,
                            &chat.message,
                        );
                        message.clone_from(&chat.message);
                        name.clone_from(&chat.display_name);
                        rendered.clone_from(&chat.rendered);
                    }
                }),
            )
            .await;
        (!chat.cancelled).then_some((chat, unchanged))
    }

    async fn dispatch_chat(
        self: &Arc<Self>,
        player: &Arc<Player>,
        original: &str,
        source: ChatSource<'_>,
    ) -> bool {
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
            return false;
        }
        let display_name = player.get_display_name();
        let format = &self.advanced_config.chat.format;
        let Some((text, custom)) = self
            .legacy_chat_format(player, &display_name, event.message)
            .await
        else {
            return false;
        };
        let text =
            seasonal_events::modify_chat_message(&text, &self.advanced_config).unwrap_or(text);
        let message = TextComponent::text(text.clone());
        let automatic = custom.is_none();
        let native_bedrock = matches!(source, ChatSource::Bedrock(_))
            && automatic
            && *format == pumpkin_config::ChatConfig::default().format;
        let rendered = custom.unwrap_or_else(|| {
            TextComponent::chat_decorated_components(format, &display_name, &message)
        });
        let chat = PlayerChatRenderEvent {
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
        let Some((chat, unchanged)) = self.render_chat(chat, automatic).await else {
            return false;
        };
        tracing::info!(
            "<chat> {}: {}",
            player.gameprofile.name,
            chat.message.clone().get_text()
        );
        let delivery = if let ChatSource::Bedrock(filtered) = source {
            let packet = (native_bedrock && unchanged).then(|| {
                SText::chat_with_xuid(
                    text,
                    chat.display_name
                        .0
                        .to_bedrock_legacy(pumpkin_util::translation::Locale::EnUs),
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
        true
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
                            signature: chat.signature.clone(),
                            timestamp: chat.timestamp,
                            salt: chat.salt,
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

#[cfg(test)]
mod tests {
    use super::{PlayerChatMessage, TextComponent};
    use pumpkin_util::translation::Locale;

    #[test]
    fn decoration_preserves_components_and_never_interprets_inserted_tokens() {
        let name = TextComponent::text("{MESSAGE}").bold();
        let text = TextComponent::text("&aHello").italic();
        let result =
            TextComponent::chat_decorated_components("{DISPLAYNAME} &7{MESSAGE}", &name, &text);
        assert_eq!(result.0.extra[0], name.0);
        assert_eq!(result.0.extra[2].style.italic, Some(true));
        assert!(
            result
                .0
                .to_bedrock_legacy(Locale::EnUs)
                .contains("§7§o&aHello")
        );
        assert_eq!(result.get_text(), "{MESSAGE} &aHello");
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
