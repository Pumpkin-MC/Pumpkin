// Last verified for v2259

use crate::{
    bedrock::types::{
        TextPacketTypeAuthorAndMessage, TextPacketTypeMessageAndParams, TextPacketTypeMessageOnly,
    },
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};
use pumpkin_macros::packet;
use std::borrow::Cow;

/// Transmits in-game chat messages, system alerts, popups, and raw JSON text between client and server.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/text-packet/>
#[derive(Debug, PacketRead, PacketReadSlice, PacketWrite)]
#[packet(9)]
pub struct BText<'a> {
    /// Whether translation is requested for localization strings in the message.
    pub localize: bool,
    pub body: TextPacketBody<'a>,
    /// Sender Xbox Live User ID (XUID).
    #[serial(max_length = 64)]
    pub senders_xuid: Cow<'a, str>,
    /// Platform-specific chat identifier (e.g. Nintendo Switch chat isolation).
    #[serial(max_length = 256)]
    pub platform_id: Cow<'a, str>,
    /// Optional profanity-filtered message for clients with filtering enabled.
    #[serial(max_length = 65536)]
    pub filtered_message: Option<Cow<'a, str>>,
}

/// Anonymous type of the `Body` field of `TextPacket`
///
/// oneOf<MessageOnly, AuthorAndMessage, MessageAndParams>
///
/// Part of: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/text-packet/>
#[derive(Debug, Clone, PartialEq, Eq, PacketRead, PacketReadSlice, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum TextPacketBody<'a> {
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/message-only/>
    MessageOnly {
        r#type: TextPacketTypeMessageOnly,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
    },
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/author-and-message/>
    AuthorAndMessage {
        r#type: TextPacketTypeAuthorAndMessage,
        #[serial(max_length = 256)]
        player_name: Cow<'a, str>,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
    },
    /// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/message-and-params/>
    MessageAndParams {
        r#type: TextPacketTypeMessageAndParams,
        #[serial(min_length = 1, max_length = 65536)]
        message: Cow<'a, str>,
        #[serial(max_items = 4)]
        parameter_list: Vec<Cow<'a, str>>,
        queue: bool,
    },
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
            localize: false,
            body: TextPacketBody::AuthorAndMessage {
                r#type: TextPacketTypeAuthorAndMessage::Chat,
                player_name: Cow::Owned(source_name),
                message: Cow::Owned(if message.is_empty() {
                    " ".to_string()
                } else {
                    message
                }),
            },
            senders_xuid: Cow::Owned(xuid),
            platform_id: Cow::Borrowed(""),
            filtered_message: filtered_message.map(Cow::Owned),
        }
    }

    #[must_use]
    pub fn translation(message: String, parameters: Vec<String>) -> Self {
        Self {
            localize: true,
            body: TextPacketBody::MessageAndParams {
                r#type: TextPacketTypeMessageAndParams::Translate,
                message: Cow::Owned(message),
                parameter_list: parameters.into_iter().map(Cow::Owned).collect(),
                queue: false,
            },
            senders_xuid: Cow::Borrowed(""),
            platform_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }

    #[must_use]
    pub fn system_message(message: String) -> Self {
        Self::message_only(
            TextPacketTypeMessageOnly::SystemMessage,
            if message.is_empty() {
                " ".to_string()
            } else {
                message
            },
        )
    }

    #[must_use]
    pub const fn json(message: String) -> Self {
        Self::message_only(TextPacketTypeMessageOnly::TextObject, message)
    }

    const fn message_only(r#type: TextPacketTypeMessageOnly, message: String) -> Self {
        Self {
            localize: false,
            body: TextPacketBody::MessageOnly {
                r#type,
                message: Cow::Owned(message),
            },
            senders_xuid: Cow::Borrowed(""),
            platform_id: Cow::Borrowed(""),
            filtered_message: None,
        }
    }
}

impl<'a> TextPacketBody<'a> {
    #[must_use]
    pub fn into_message(self) -> Cow<'a, str> {
        match self {
            Self::MessageOnly { message, .. }
            | Self::AuthorAndMessage { message, .. }
            | Self::MessageAndParams { message, .. } => message,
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
