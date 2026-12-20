// Last verified for v2259

use pumpkin_macros::packet;
use std::io::{Error, ErrorKind, Read, Write};

use crate::{
    bedrock::types::{DisconnectFailReason, DisconnectPacketMessages},
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite},
};

/// Ends a connection with a reason code and optional messages.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/disconnect-packet/>
#[derive(Debug, PartialEq, Eq)]
#[packet(5)]
pub struct BDisconnect {
    /// Disconnect reason code determining the message shown on the client disconnect screen.
    pub reason: DisconnectFailReason,
    /// Disconnect explanation message displayed to the user.
    pub messages: Option<DisconnectPacketMessages>,
}

impl BDisconnect {
    #[must_use]
    pub fn new(reason: DisconnectFailReason, message: String) -> Self {
        Self {
            reason,
            messages: (!message.is_empty()).then(|| DisconnectPacketMessages {
                message: message.clone(),
                filtered_message: message,
            }),
        }
    }
}

impl PacketWrite for BDisconnect {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.reason.write(writer)?;

        // The wire variant lists the message payload first and null second.
        if let Some(messages) = &self.messages {
            VarUInt(0).write(writer)?;
            messages.write(writer)?;
        } else {
            VarUInt(1).write(writer)?;
        }

        Ok(())
    }
}

impl PacketRead for BDisconnect {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let reason = DisconnectFailReason::read(reader)?;
        let messages = match VarUInt::read(reader)?.0 {
            0 => Some(DisconnectPacketMessages::read(reader)?),
            1 => None,
            tag => {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("Invalid disconnect message tag {tag}"),
                ));
            }
        };
        Ok(Self { reason, messages })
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
        let messages = packet.messages.as_ref().unwrap();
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
            ErrorKind::InvalidData
        );
    }
}
