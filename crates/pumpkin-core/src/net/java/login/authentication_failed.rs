#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::java::client::login::CLoginPluginRequest;

use crate::{
    net::java::pending::PendingPluginLogin,
    plugin::api::events::player::player_authentication_failed::{
        LoginDecision, LoginQueryAnswer, PlayerAuthenticationFailedEvent,
    },
};

impl PendingConnection {
    /// Lets plugins decide on a login the session server rejected. Without one it is denied.
    pub(super) async fn handle_authentication_failed(
        &mut self,
        server: &Arc<Server>,
        stream_keys: StreamKeys,
        server_hash: String,
        answer: Option<LoginQueryAnswer>,
    ) -> Option<PacketHandlerResult> {
        let Some(profile) = self.gameprofile.as_ref() else {
            self.close();
            return Some(PacketHandlerResult::Stop);
        };
        let kick_message = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_DISCONNECT_UNVERIFIED_USERNAME,
            translation::bedrock::DISCONNECT_LOGINFAILEDINFO_INVALIDSESSION,
            [],
        );
        let event = PlayerAuthenticationFailedEvent {
            connection_id: self.id,
            player_name: profile.name.clone(),
            player_uuid: profile.id,
            ip_address: self.address,
            server_hash: server_hash.clone(),
            answer,
            decision: LoginDecision::Deny,
            kick_message: kick_message.clone(),
        };
        // Nobody may join on the word of one handler when another one could not have its say.
        let Ok(event) = server.plugin_manager.try_fire(server, event).await else {
            self.kick(kick_message).await;
            return Some(PacketHandlerResult::Stop);
        };

        match event.decision {
            LoginDecision::Deny => {
                self.kick(event.kick_message).await;
                Some(PacketHandlerResult::Stop)
            }
            LoginDecision::Query { channel, data } => {
                let message_id: i32 = rand::random();
                let query = CLoginPluginRequest::new(message_id.into(), &channel, &data);
                if !self.send_login_query(&query).await {
                    self.kick(event.kick_message).await;
                    return Some(PacketHandlerResult::Stop);
                }
                self.pending_plugin_login = Some(PendingPluginLogin {
                    server_hash,
                    stream_keys,
                    message_id,
                    channel,
                });
                None
            }
            LoginDecision::Accept { uuid, name } => {
                if name.is_empty() || !is_valid_player_name(&name) {
                    warn!("A plugin accepted a login with the invalid player name '{name}'");
                    self.kick(TextComponent::text("Invalid characters in username"))
                        .await;
                    return Some(PacketHandlerResult::Stop);
                }
                self.gameprofile = Some(GameProfile {
                    id: uuid,
                    name,
                    properties: ArcSwap::new(Arc::new(Vec::new())),
                    profile_actions: None,
                });
                self.finish_authentication(server, stream_keys).await
            }
        }
    }

    pub(super) async fn handle_login_query_answer(
        &mut self,
        server: &Arc<Server>,
        pending: PendingPluginLogin,
        response: SLoginPluginResponse,
    ) -> Option<PacketHandlerResult> {
        if response.message_id.0 != pending.message_id {
            self.kick(TextComponent::text("Unexpected login plugin response"))
                .await;
            return Some(PacketHandlerResult::Stop);
        }
        let answer = LoginQueryAnswer {
            channel: pending.channel,
            data: response.data.map(Into::into),
        };
        self.handle_authentication_failed(
            server,
            pending.stream_keys,
            pending.server_hash,
            Some(answer),
        )
        .await
    }
}
