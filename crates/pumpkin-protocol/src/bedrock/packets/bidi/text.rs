use crate::{
    bedrock::types::TextPacketType,
    codec::var_uint::VarUInt,
    serial::{
        PacketCollectionRead, PacketCollectionReadSlice, PacketRead, PacketReadSlice, PacketWrite,
    },
};
use pumpkin_macros::packet;
use std::borrow::Cow;
use std::io::{Error, ErrorKind, Read, Write};

const MAX_MESSAGE_LENGTH: usize = 65536;
const MAX_PLAYER_NAME_LENGTH: usize = 256;
const MAX_XUID_LENGTH: usize = 64;
const MAX_PLATFORM_ID_LENGTH: usize = 256;
const MAX_PARAMETERS: usize = 4;

fn checked_len(len: u32, max: usize, field: &str) -> Result<usize, Error> {
    let len = len as usize;
    if len > max {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{field} length {len} exceeds maximum {max}"),
        ));
    }
    Ok(len)
}

fn read_str_slice<'a>(buf: &mut &'a [u8], max: usize, field: &str) -> Result<&'a str, Error> {
    let len = checked_len(VarUInt::read_slice(buf)?.0, max, field)?;
    <&'a str>::read_collection_slice(buf, len)
}

fn read_string<R: Read>(reader: &mut R, max: usize, field: &str) -> Result<String, Error> {
    let len = checked_len(VarUInt::read(reader)?.0, max, field)?;
    String::read_collection(reader, len)
}

/// Transmits in-game chat messages, system alerts, popups, and raw JSON text between client and server.
#[derive(Debug)]
#[packet(9)]
pub struct BText<'a> {
    /// Whether translation is requested for localization strings in the message.
    pub needs_translation: bool,
    /// Formatting category and presentation target of the text.
    pub r#type: TextPacketType,
    /// Sender username (included in chat, whisper, and announcement packets).
    pub source_name: Cow<'a, str>,
    /// Primary text content or translation key.
    pub message: Cow<'a, str>,
    /// Localization substitution arguments for translation or popup texts.
    pub parameters: Vec<Cow<'a, str>>,
    /// Queues jukebox popups behind the current one when true (written for `Translation`, `Popup`, and `JukeboxPopup`).
    pub queue: bool,
    /// Sender Xbox Live User ID (XUID).
    pub xuid: Cow<'a, str>,
    /// Platform-specific chat identifier (e.g. Nintendo Switch chat isolation).
    pub platform_chat_id: Cow<'a, str>,
    /// Optional profanity-filtered message for clients with filtering enabled.
    pub filtered_message: Option<Cow<'a, str>>,
}

impl BText<'_> {
    const fn get_category(&self) -> u8 {
        match self.r#type {
            TextPacketType::Raw
            | TextPacketType::Tip
            | TextPacketType::System
            | TextPacketType::JsonWhisper
            | TextPacketType::JsonAnnouncement
            | TextPacketType::Json => 0,

            TextPacketType::Chat | TextPacketType::Whisper | TextPacketType::Announcement => 1,

            TextPacketType::Translation | TextPacketType::Popup | TextPacketType::JukeboxPopup => 2,
        }
    }
}

impl BText<'static> {
    #[must_use]
    pub fn new(message: String, source_name: String) -> Self {
        Self::chat_with_xuid(message, source_name, String::new(), None)
    }

    #[must_use]
    pub fn chat_with_xuid(
        message: String,
        source_name: String,
        xuid: String,
        filtered_message: Option<String>,
    ) -> Self {
        Self {
            needs_translation: false,
            r#type: TextPacketType::Chat,
            source_name: Cow::Owned(source_name),
            message: Cow::Owned(if message.is_empty() {
                " ".to_string()
            } else {
                message
            }),
            parameters: Vec::new(),
            queue: false,
            xuid: Cow::Owned(xuid),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: filtered_message.map(Cow::Owned),
        }
    }

    #[must_use]
    pub fn translation(message: String, parameters: Vec<String>) -> Self {
        Self {
            needs_translation: true,
            r#type: TextPacketType::Translation,
            source_name: Cow::Borrowed(""),
            message: Cow::Owned(message),
            parameters: parameters.into_iter().map(Cow::Owned).collect(),
            queue: false,
            xuid: Cow::Borrowed(""),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }

    #[must_use]
    pub fn system_message(message: String) -> Self {
        Self {
            needs_translation: false,
            r#type: TextPacketType::System,
            source_name: Cow::Borrowed(""),
            message: Cow::Owned(if message.is_empty() {
                " ".to_string()
            } else {
                message
            }),
            parameters: Vec::new(),
            queue: false,
            xuid: Cow::Borrowed(""),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }

    #[must_use]
    pub const fn json(message: String) -> Self {
        Self {
            needs_translation: false,
            r#type: TextPacketType::Json,
            source_name: Cow::Borrowed(""),
            message: Cow::Owned(message),
            parameters: Vec::new(),
            queue: false,
            xuid: Cow::Borrowed(""),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }
}

impl<'a> PacketReadSlice<'a> for BText<'a> {
    fn read_slice(buf: &mut &'a [u8]) -> Result<Self, Error> {
        let needs_translation = bool::read_slice(buf)?;
        let _category = u8::read_slice(buf)?;
        let r#type = TextPacketType::read_slice(buf)?;

        let mut source_name = "";
        let message;
        let mut parameters: Vec<Cow<'a, str>> = Vec::new();
        let mut queue = false;

        match r#type {
            TextPacketType::Chat | TextPacketType::Whisper | TextPacketType::Announcement => {
                source_name = read_str_slice(buf, MAX_PLAYER_NAME_LENGTH, "player name")?;
                message = read_str_slice(buf, MAX_MESSAGE_LENGTH, "message")?;
            }
            TextPacketType::Raw
            | TextPacketType::Tip
            | TextPacketType::System
            | TextPacketType::JsonWhisper
            | TextPacketType::Json
            | TextPacketType::JsonAnnouncement => {
                message = read_str_slice(buf, MAX_MESSAGE_LENGTH, "message")?;
            }
            TextPacketType::Translation | TextPacketType::Popup | TextPacketType::JukeboxPopup => {
                message = read_str_slice(buf, MAX_MESSAGE_LENGTH, "message")?;
                let count = checked_len(VarUInt::read_slice(buf)?.0, MAX_PARAMETERS, "parameters")?;
                for _ in 0..count {
                    parameters.push(Cow::Borrowed(<&'a str>::read_slice(buf)?));
                }
                queue = bool::read_slice(buf)?;
            }
        }

        let xuid = read_str_slice(buf, MAX_XUID_LENGTH, "xuid")?;
        let platform_chat_id = read_str_slice(buf, MAX_PLATFORM_ID_LENGTH, "platform id")?;

        let filtered_message = bool::read_slice(buf)?
            .then(|| read_str_slice(buf, MAX_MESSAGE_LENGTH, "filtered message").map(Cow::Borrowed))
            .transpose()?;

        Ok(Self {
            needs_translation,
            r#type,
            source_name: Cow::Borrowed(source_name),
            message: Cow::Borrowed(message),
            parameters,
            queue,
            xuid: Cow::Borrowed(xuid),
            platform_chat_id: Cow::Borrowed(platform_chat_id),
            filtered_message,
        })
    }
}

impl PacketRead for BText<'static> {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let needs_translation = bool::read(reader)?;
        let _category = u8::read(reader)?;
        let r#type = TextPacketType::read(reader)?;

        let mut source_name = String::new();
        #[expect(unused)]
        let mut message = String::new();
        let mut parameters = Vec::new();
        let mut queue = false;

        match r#type {
            TextPacketType::Chat | TextPacketType::Whisper | TextPacketType::Announcement => {
                source_name = read_string(reader, MAX_PLAYER_NAME_LENGTH, "player name")?;
                message = read_string(reader, MAX_MESSAGE_LENGTH, "message")?;
            }
            TextPacketType::Raw
            | TextPacketType::Tip
            | TextPacketType::System
            | TextPacketType::JsonWhisper
            | TextPacketType::Json
            | TextPacketType::JsonAnnouncement => {
                message = read_string(reader, MAX_MESSAGE_LENGTH, "message")?;
            }
            TextPacketType::Translation | TextPacketType::Popup | TextPacketType::JukeboxPopup => {
                message = read_string(reader, MAX_MESSAGE_LENGTH, "message")?;
                let count = checked_len(VarUInt::read(reader)?.0, MAX_PARAMETERS, "parameters")?;
                for _ in 0..count {
                    parameters.push(Cow::Owned(String::read(reader)?));
                }
                queue = bool::read(reader)?;
            }
        }

        let xuid = read_string(reader, MAX_XUID_LENGTH, "xuid")?;
        let platform_chat_id = read_string(reader, MAX_PLATFORM_ID_LENGTH, "platform id")?;

        let filtered_message = bool::read(reader)?
            .then(|| read_string(reader, MAX_MESSAGE_LENGTH, "filtered message").map(Cow::Owned))
            .transpose()?;

        Ok(Self {
            needs_translation,
            r#type,
            source_name: Cow::Owned(source_name),
            message: Cow::Owned(message),
            parameters,
            queue,
            xuid: Cow::Owned(xuid),
            platform_chat_id: Cow::Owned(platform_chat_id),
            filtered_message,
        })
    }
}

impl PacketWrite for BText<'_> {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.needs_translation.write(writer)?;

        let category = self.get_category();
        category.write(writer)?;

        self.r#type.write(writer)?;

        match self.r#type {
            TextPacketType::Chat | TextPacketType::Whisper | TextPacketType::Announcement => {
                self.source_name.as_ref().write(writer)?;
                self.message.as_ref().write(writer)?;
            }
            TextPacketType::Raw
            | TextPacketType::Tip
            | TextPacketType::System
            | TextPacketType::JsonWhisper
            | TextPacketType::Json
            | TextPacketType::JsonAnnouncement => {
                self.message.as_ref().write(writer)?;
            }
            TextPacketType::Translation | TextPacketType::Popup | TextPacketType::JukeboxPopup => {
                self.message.as_ref().write(writer)?;
                VarUInt(self.parameters.len() as u32).write(writer)?;
                for param in &self.parameters {
                    param.as_ref().write(writer)?;
                }
                self.queue.write(writer)?;
            }
        }

        self.xuid.as_ref().write(writer)?;
        self.platform_chat_id.as_ref().write(writer)?;

        if let Some(msg) = &self.filtered_message {
            true.write(writer)?;
            msg.as_ref().write(writer)?;
        } else {
            false.write(writer)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_text_roundtrip_includes_queue_flag() {
        let mut packet =
            BText::translation("chat.type.text".into(), vec!["Steve".into(), "hi".into()]);
        packet.queue = true;

        let mut encoded = Vec::new();
        packet.write(&mut encoded).expect("encode text packet");

        let decoded = BText::read(&mut encoded.as_slice()).expect("decode text packet");
        assert!(decoded.needs_translation);
        assert_eq!(decoded.r#type, TextPacketType::Translation);
        assert_eq!(decoded.message, "chat.type.text");
        assert_eq!(
            decoded.parameters,
            vec![Cow::Borrowed("Steve"), Cow::Borrowed("hi")]
        );
        assert!(decoded.queue);

        let mut slice = encoded.as_slice();
        let decoded_slice = BText::read_slice(&mut slice).expect("decode slice");
        assert!(decoded_slice.queue);
        assert!(slice.is_empty());
    }
}
