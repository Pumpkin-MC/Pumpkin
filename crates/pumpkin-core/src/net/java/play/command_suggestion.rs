#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_command_suggestion(
        &self,
        player: &Arc<Player>,
        packet: &SCommandSuggestion<'_>,
        server: &Arc<Server>,
    ) {
        let Some(cmd) = &packet.command.get(1..) else {
            return;
        };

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
            // The client counts UTF-16 units and the leading slash, which the dispatcher never sees.
            (cmd[..range.start].encode_utf16().count() as i32 + 1).into(),
            (cmd[range.start..range.end].encode_utf16().count() as i32).into(),
            matches,
        );

        player.try_send_client_packet(&response);
    }
}
