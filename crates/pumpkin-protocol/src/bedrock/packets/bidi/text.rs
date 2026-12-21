// Last verified for v2259

use crate::{
    bedrock::types::{AuthorAndMessageType, MessageAndParamsType, MessageOnlyType, TextPacketBody},
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};
use pumpkin_macros::packet;
use std::borrow::Cow;

/// Transmits in-game chat messages, system alerts, popups, and raw JSON text between client and server.
#[derive(Debug, PacketRead, PacketReadSlice, PacketWrite)]
#[packet(9)]
pub struct BText<'a> {
    /// Whether translation is requested for localization strings in the message.
    pub needs_translation: bool,
    pub body: TextPacketBody<'a>,
    /// Sender Xbox Live User ID (XUID).
    #[serial(max_length = 64)]
    pub xuid: Cow<'a, str>,
    /// Platform-specific chat identifier (e.g. Nintendo Switch chat isolation).
    #[serial(max_length = 256)]
    pub platform_chat_id: Cow<'a, str>,
    /// Optional profanity-filtered message for clients with filtering enabled.
    #[serial(max_length = 65536)]
    pub filtered_message: Option<Cow<'a, str>>,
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
            body: TextPacketBody::AuthorAndMessage {
                r#type: AuthorAndMessageType::Chat,
                player_name: Cow::Owned(source_name),
                message: Cow::Owned(if message.is_empty() {
                    " ".to_string()
                } else {
                    message
                }),
            },
            xuid: Cow::Owned(xuid),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: filtered_message.map(Cow::Owned),
        }
    }

    #[must_use]
    pub fn translation(message: String, parameters: Vec<String>) -> Self {
        Self {
            needs_translation: true,
            body: TextPacketBody::MessageAndParams {
                r#type: MessageAndParamsType::Translation,
                message: Cow::Owned(message),
                parameters: parameters.into_iter().map(Cow::Owned).collect(),
                queue: false,
            },
            xuid: Cow::Borrowed(""),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }

    #[must_use]
    pub fn system_message(message: String) -> Self {
        Self::message_only(
            MessageOnlyType::System,
            if message.is_empty() {
                " ".to_string()
            } else {
                message
            },
        )
    }

    #[must_use]
    pub const fn json(message: String) -> Self {
        Self::message_only(MessageOnlyType::Json, message)
    }

    const fn message_only(r#type: MessageOnlyType, message: String) -> Self {
        Self {
            needs_translation: false,
            body: TextPacketBody::MessageOnly {
                r#type,
                message: Cow::Owned(message),
            },
            xuid: Cow::Borrowed(""),
            platform_chat_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_text_matches_wire_layout() {
        let mut packet = BText::translation("key".into(), vec!["a".into()]);
        if let TextPacketBody::MessageAndParams { queue, .. } = &mut packet.body {
            *queue = true;
        }

        let mut encoded = Vec::new();
        packet.write(&mut encoded).expect("encode text packet");
        assert_eq!(
            encoded,
            [1, 2, 2, 3, b'k', b'e', b'y', 1, 1, b'a', 1, 0, 0, 0]
        );

        let decoded = BText::read(&mut encoded.as_slice()).expect("decode text packet");
        assert_eq!(decoded.body, packet.body);

        let mut slice = encoded.as_slice();
        let decoded_slice = BText::read_slice(&mut slice).expect("decode slice");
        assert_eq!(decoded_slice.body, packet.body);
        assert!(slice.is_empty());
    }

    #[test]
    fn empty_message_is_rejected() {
        let encoded = [0, 0, 0, 0, 0, 0, 0];
        assert!(BText::read(&mut encoded.as_slice()).is_err());
    }
}
