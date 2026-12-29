#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_sign_update(&self, player: &Player, sign_data: &SUpdateSign<'_>) {
        player.update_last_action_time();
        let lines = [
            sign_data.line_1,
            sign_data.line_2,
            sign_data.line_3,
            sign_data.line_4,
        ]
        .map(strip_formatting);
        player.update_sign_text(
            sign_data.location,
            sign_data.is_front_text,
            lines.each_ref().map(String::as_str),
        );
    }
}

/// ChatFormatting.stripFormatting only removes valid legacy formatting sequences.
fn strip_formatting(line: &str) -> String {
    let mut chars = line.chars().peekable();
    let mut result = String::with_capacity(line.len());
    while let Some(c) = chars.next() {
        if c == '§'
            && chars
                .next_if(
                    |code| matches!(code.to_ascii_lowercase(),'0'..='9'|'a'..='f'|'k'..='o'|'r'),
                )
                .is_some()
        {
            continue;
        }
        result.push(c);
    }
    result
}
