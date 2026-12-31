use crate::serial::{PacketRead, PacketReadSlice, PacketWrite};

/*
<https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/text-packet-type/>

All uses of this enum are constrained to subsets, which are separated out down below.
This block shows the full set of enum variants.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum TextPacketType {
    Raw,
    Chat,
    Translate,
    Popup,
    JukeboxPopup,
    Tip,
    SystemMessage,
    Whisper,
    Annoucement,
    TextObjectWhisper
    TextObject,
    TextObjectAnnoucement
}
*/

/// Used for `TextPacketBody::MessageOnly`
///
/// Enum values [0, 5, 6, 9, 10, 11] of `TextPacketType`
///
/// Subset of: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/text-packet-type/>
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum TextPacketTypeMessageOnly {
    /// Unformatted raw text message.
    Raw = 0,
    /// Small tip text displayed above the hotbar.
    Tip = 5,
    /// Server system notification message.
    SystemMessage = 6,
    /// Formatted JSON whisper message.
    TextObjectWhisper = 9,
    /// Formatted raw JSON message.
    TextObject = 10,
    /// Formatted JSON announcement.
    TextObjectAnnoucement = 11,
}

/// Used for `TextPacketBody::AuthorAndMessage`
///
/// Enum values [1, 7, 8] of `TextPacketType`
///
/// Subset of: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/text-packet-type/>
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum TextPacketTypeAuthorAndMessage {
    /// Standard player chat message.
    Chat = 1,
    /// Private whisper message directed to a specific player.
    Whisper = 7,
    /// Global server announcement message.
    Announcement = 8,
}

/// Used for `TextPacketBody::MessageAndParams`
///
/// Enum values [2, 3, 4] of `TextPacketType`
///
/// Subset of: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/text-packet-type/>
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u8)]
pub enum TextPacketTypeMessageAndParams {
    /// Translatable localization key with arguments.
    Translate = 2,
    /// Brief popup message displayed above the action bar.
    Popup = 3,
    /// Jukebox disc track notification popup.
    JukeboxPopup = 4,
}
