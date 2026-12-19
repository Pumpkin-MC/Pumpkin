#[allow(clippy::wildcard_imports)]
use super::*;
use crate::command::client_suggestions::complete_command_name;
use pumpkin_protocol::java::client::play::CommandSuggestion;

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

        let dispatcher = server.command_dispatcher.load();
        let (before, word) = split_last_word(cmd);
        // Clients since 1.13 complete the command's name themselves
        let suggestions: Vec<_> = if before.is_empty() {
            complete_command_name(player, server, &dispatcher, word)
                .into_iter()
                .map(|name| CommandSuggestion::new(name, None))
                .collect()
        } else {
            dispatcher.suggest(cmd, &player.get_command_source(server))
        };

        let response = CCommandSuggestions::new(
            packet.id,
            // After the leading slash
            (java_length(before) + 1).into(),
            java_length(word).into(),
            suggestions.into(),
        );

        player.try_send_client_packet(&response);
    }
}

/// Splits off the word being completed.
fn split_last_word(cmd: &str) -> (&str, &str) {
    let start = cmd
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, space)| at + space.len_utf8());
    cmd.split_at(start)
}

/// The length of `text` in Java, which counts UTF-16 units.
fn java_length(text: &str) -> i32 {
    text.encode_utf16().count() as i32
}

#[cfg(test)]
mod tests {
    use super::{java_length, split_last_word};

    #[test]
    fn the_last_word_is_completed() {
        assert_eq!(split_last_word(""), ("", ""));
        assert_eq!(split_last_word("gi"), ("", "gi"));
        assert_eq!(split_last_word("give "), ("give ", ""));
        assert_eq!(split_last_word("give @s st"), ("give @s ", "st"));
    }

    #[test]
    fn ranges_count_utf16_units() {
        for (text, length) in [("gi", 2), ("é", 1), ("😀", 2)] {
            assert_eq!(java_length(text), length, "{text}");
        }
    }
}
