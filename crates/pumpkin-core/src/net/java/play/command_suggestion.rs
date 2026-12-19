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

        let (start, length) = last_word(cmd);
        let suggestions = server
            .command_dispatcher
            .load()
            .suggest(cmd, &player.get_command_source(server));

        let response = CCommandSuggestions::new(
            packet.id,
            // After the leading slash
            ((start + 1) as i32).into(),
            (length as i32).into(),
            suggestions.into(),
        );

        player.try_send_client_packet(&response);
    }
}

/// Start and length of the word being completed. The first one is the command's name, which
/// clients before 1.13 ask for as well.
fn last_word(cmd: &str) -> (usize, usize) {
    let start = cmd
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, space)| at + space.len_utf8());
    (start, cmd.len() - start)
}

#[cfg(test)]
mod tests {
    use super::last_word;

    #[test]
    fn the_last_word_is_completed() {
        assert_eq!(last_word(""), (0, 0));
        assert_eq!(last_word("gi"), (0, 2));
        assert_eq!(last_word("give "), (5, 0));
        assert_eq!(last_word("give @s st"), (8, 2));
    }
}
