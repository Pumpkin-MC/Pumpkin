use std::sync::Mutex;

use pumpkin_protocol::bedrock::client::command_output::CCommandOutput;

#[allow(clippy::wildcard_imports)]
use super::*;
use crate::command::context::command_source::AutomationOutput;

impl BedrockClient {
    pub async fn handle_chat_command(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: SCommandRequest<'_>,
    ) {
        if let Some(reply) = execute_chat_command(player, server, &packet).await {
            self.try_enqueue_client_packet(&reply);
        }
    }
}

pub(crate) async fn execute_chat_command<'a>(
    player: &Arc<Player>,
    server: &Arc<Server>,
    packet: &'a SCommandRequest<'a>,
) -> Option<CCommandOutput<'a>> {
    player.update_last_action_time();
    if player.check_chat_spam(server, crate::entity::player::SpamType::Command) {
        return None;
    }
    let automation =
        packet.origin.r#type == "automationplayer" && !packet.origin.request_id.is_empty();
    let output = automation.then(|| Arc::new(Mutex::new(Some(AutomationOutput::default()))));
    let command = packet.command.strip_prefix('/').unwrap_or(&packet.command);

    send_cancellable! {{
        server;
        PlayerCommandPreprocessEvent {
            player: player.clone(),
            command: command.to_string(),
            cancelled: false
        };

        'after: {
            let command = event.command;
            let dispatcher = server.command_dispatcher.load();
            let mut source = player.get_command_source(server);
            source.automation_output.clone_from(&output);
            dispatcher.handle_command(&source, &command);

            if server.advanced_config.commands.log_console {
                info!(
                    "Player ({}): executed command /{}",
                    player.gameprofile.name,
                    command
                );
            }
        }
    }}

    let AutomationOutput {
        success_count,
        messages,
    } = output.and_then(|output| {
        output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    })?;
    let mut status_message = String::new();
    for (index, message) in messages.into_iter().enumerate() {
        if index != 0 {
            status_message.push('\n');
        }
        status_message.push_str(&message.get_text());
    }
    let data_set = serde_json::json!({
        "statusCode": if success_count > 0 { 0 } else { -1 },
        "statusMessage": status_message,
    })
    .to_string();
    Some(CCommandOutput {
        origin: &packet.origin,
        success_count,
        data_set,
    })
}
