#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub async fn handle_chat_command(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: SCommandRequest<'_>,
    ) {
        server
            .run_player_command(
                player,
                packet.command.strip_prefix('/').unwrap_or(&packet.command),
            )
            .await;
    }
}
