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
        let (slash, cmd) = split_slash(packet.command);
        let dispatcher = server.command_dispatcher.load();
        let (before, word) = split_last_word(cmd);
        // Clients since 1.13 complete the command's name themselves
        // TODO: complete from the names last sent to the player, so a slow `PlayerCommandSendEvent`
        // listener can't hold up the tick here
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
            (java_length(slash) + java_length(before)).into(),
            java_length(word).into(),
            suggestions.into(),
        );

        player.try_send_client_packet(&response);
    }
}

/// Splits off the leading slash, which command blocks may leave out.
fn split_slash(input: &str) -> (&str, &str) {
    input.split_at(usize::from(input.starts_with('/')))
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
    use super::{java_length, split_last_word, split_slash};

    #[test]
    fn only_a_leading_slash_is_skipped() {
        assert_eq!(split_slash("/give"), ("/", "give"));
        assert_eq!(split_slash("//wand"), ("/", "/wand"));
        assert_eq!(split_slash("give"), ("", "give"));
        assert_eq!(split_slash("é"), ("", "é"));
        assert_eq!(split_slash(""), ("", ""));
    }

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
