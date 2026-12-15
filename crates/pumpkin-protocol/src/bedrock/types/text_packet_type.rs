use crate::serial::{PacketRead, PacketReadSlice, PacketWrite};

/// Formatting type and destination UI layer for Bedrock text packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum TextPacketType {
    /// Unformatted raw text message.
    Raw = 0,
    /// Standard player chat message.
    Chat = 1,
    /// Translatable localization key with arguments.
    Translation = 2,
    /// Brief popup message displayed above the action bar.
    Popup = 3,
    /// Jukebox disc track notification popup.
    JukeboxPopup = 4,
    /// Small tip text displayed above the hotbar.
    Tip = 5,
    /// Server system notification message.
    System = 6,
    /// Private whisper message directed to a specific player.
    Whisper = 7,
    /// Global server announcement message.
    Announcement = 8,
    /// Formatted JSON whisper message.
    JsonWhisper = 9,
    /// Formatted raw JSON message.
    Json = 10,
    /// Formatted JSON announcement.
    JsonAnnouncement = 11,
}
