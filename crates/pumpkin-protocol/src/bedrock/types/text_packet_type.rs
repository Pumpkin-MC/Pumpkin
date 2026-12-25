use crate::serial::{PacketRead, PacketReadSlice, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum MessageOnlyType {
    /// Unformatted raw text message.
    Raw = 0,
    /// Small tip text displayed above the hotbar.
    Tip = 5,
    /// Server system notification message.
    System = 6,
    /// Formatted JSON whisper message.
    JsonWhisper = 9,
    /// Formatted raw JSON message.
    Json = 10,
    /// Formatted JSON announcement.
    JsonAnnouncement = 11,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum AuthorAndMessageType {
    /// Standard player chat message.
    Chat = 1,
    /// Private whisper message directed to a specific player.
    Whisper = 7,
    /// Global server announcement message.
    Announcement = 8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum MessageAndParamsType {
    /// Translatable localization key with arguments.
    Translation = 2,
    /// Brief popup message displayed above the action bar.
    Popup = 3,
    /// Jukebox disc track notification popup.
    JukeboxPopup = 4,
}
