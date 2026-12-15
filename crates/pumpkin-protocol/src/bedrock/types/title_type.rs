use crate::serial::PacketWrite;

/// Action or display target of a title packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum TitleType {
    /// Clears any currently displayed title.
    Clear,
    /// Resets title animations and display durations to default values.
    Reset,
    /// Displays primary title text.
    Title,
    /// Displays secondary subtitle text beneath the title.
    Subtitle,
    /// Displays text above the player's hotbar (action bar).
    Actionbar,
    /// Configures fade-in, stay, and fade-out durations without displaying new text.
    Times,
    /// Displays localized or formatted JSON text as primary title.
    TitleTextObject,
    /// Displays localized or formatted JSON text as subtitle.
    SubtitleTextObject,
    /// Displays localized or formatted JSON text on the action bar.
    ActionbarTextObject,
}
