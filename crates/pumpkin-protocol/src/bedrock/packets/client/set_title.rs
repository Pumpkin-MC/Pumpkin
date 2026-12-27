// Last verified for v2259

use crate::{bedrock::types::TitleType, serial::PacketWrite};
use pumpkin_macros::packet;

/// Displays or controls on-screen titles, subtitles, or action bar notices.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-title-packet/>
#[derive(PacketWrite)]
#[packet(88)]
pub struct CSetTitle {
    /// Operation type to perform (show text, adjust timing, clear, or reset).
    pub title_type: TitleType,
    /// Content string or raw JSON component displayed on screen.
    pub title_text: String,
    /// Duration in ticks for the title to fade in.
    #[serial(varint)]
    pub fade_in_time: i32,
    /// Duration in ticks for the title to remain fully visible.
    #[serial(varint)]
    pub stay_time: i32,
    /// Duration in ticks for the title to fade out.
    #[serial(varint)]
    pub fade_out_time: i32,
    /// Xbox Live user identifier of the recipient, if applicable.
    pub xuid: String,
    /// Platform-specific online identifier.
    pub platform_online_id: String,
    /// Sanitized version of the title message with profanity removed.
    pub filtered_title_message: String,
}

impl CSetTitle {
    /// Constructs a title packet with specified timing parameters and type.
    #[must_use]
    pub const fn new(
        title_type: TitleType,
        title_text: String,
        fade_in_time: i32,
        stay_time: i32,
        fade_out_time: i32,
    ) -> Self {
        Self {
            title_type,
            title_text,
            fade_in_time,
            stay_time,
            fade_out_time,
            xuid: String::new(),
            platform_online_id: String::new(),
            filtered_title_message: String::new(),
        }
    }
}
