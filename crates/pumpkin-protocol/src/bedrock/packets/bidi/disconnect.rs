// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{DisconnectFailReason, DisconnectPacketMessages},
    serial::{PacketRead, PacketWrite},
};

/// Ends a connection with a reason code and optional messages.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/disconnect-packet/>
#[derive(Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[packet(5)]
pub struct BDisconnect {
    /// Disconnect reason code determining the message shown on the client disconnect screen.
    pub reason: DisconnectFailReason,
    /// Disconnect explanation message displayed to the user.
    pub messages: DisconnectMessages,
}

/// Anonymous of the `Messages` field of `DisconnectPacket`
///
/// oneOf<DisconnectPacketMessages, null>
///
/// Part of: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/disconnect-packet/>
#[derive(Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum DisconnectMessages {
    Message(DisconnectPacketMessages) = 0,
    Empty = 1,
}

impl BDisconnect {
    #[must_use]
    pub fn new(reason: DisconnectFailReason, message: String) -> Self {
        Self {
            reason,
            messages: if message.is_empty() {
                DisconnectMessages::Empty
            } else {
                DisconnectMessages::Message(DisconnectPacketMessages {
                    message: message.clone(),
                    filtered_message: message,
                })
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_disconnect_with_and_without_message() {
        for (packet, bytes) in [
            (
                BDisconnect::new(DisconnectFailReason::Unknown, String::new()),
                &[0, 1][..],
            ),
            (
                BDisconnect::new(
                    DisconnectFailReason::ThirdPartyNoInternet,
                    "Leaving".to_string(),
                ),
                &b"\x0a\x00\x07Leaving\x07Leaving"[..],
            ),
        ] {
            let mut buf = Vec::new();
            packet.write(&mut buf).unwrap();
            assert_eq!(buf, bytes);
            assert_eq!(BDisconnect::read(&mut buf.as_slice()).unwrap(), packet);
        }
    }

    #[test]
    fn preserves_unrecognized_reasons_and_distinct_filtered_messages() {
        let bytes = [84, 0, 1, b'a', 1, b'*'];
        let packet = BDisconnect::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(packet.reason, DisconnectFailReason::Other(42));
        let DisconnectMessages::Message(messages) = &packet.messages else {
            panic!("expected messages");
        };
        assert_eq!(messages.message, "a");
        assert_eq!(messages.filtered_message, "*");
        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert_eq!(encoded, bytes);
    }

    #[test]
    fn disconnect_message_tag_must_identify_a_variant() {
        assert_eq!(
            BDisconnect::read(&mut [0, 2].as_slice())
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
