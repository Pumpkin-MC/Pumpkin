#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_command_suggestion(
        &self,
        player: &Arc<Player>,
        packet: &SCommandSuggestion<'_>,
        server: &Arc<Server>,
    ) {
        let cmd = packet.command.strip_prefix('/').unwrap_or(packet.command);
        let offset = packet.command.len() - cmd.len();

        let suggestions = server
            .command_dispatcher
            .load()
            .suggest_with_range(cmd, &player.get_command_source(server));
        let range = suggestions.range;
        let matches = suggestions
            .suggestions
            .into_iter()
            .map(|suggestion| {
                CommandSuggestion::new(suggestion.text.cached_text().clone(), suggestion.tooltip)
            })
            .collect();

        let response = CCommandSuggestions::new(
            packet.id,
            // Command blocks can omit the slash. Client ranges count UTF-16 units.
            ((cmd[..range.start].encode_utf16().count() + offset) as i32).into(),
            (cmd[range.start..range.end].encode_utf16().count() as i32).into(),
            matches,
        );

        player.try_send_client_packet(&response);
    }
}
