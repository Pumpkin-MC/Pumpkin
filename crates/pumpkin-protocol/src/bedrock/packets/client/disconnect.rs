// Last verified for v2259

use pumpkin_macros::packet;
use std::io::{Error, Write};

use crate::{
    bedrock::types::{DisconnectFailReason, DisconnectPacketMessages},
    codec::var_uint::VarUInt,
    serial::PacketWrite,
};

/// Sent by the server to cleanly disconnect a client with an optional error code and kick message.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/disconnect-packet/
#[packet(5)]
pub struct CDisconnect {
    /// Disconnect reason code determining the message shown on the client disconnect screen.
    pub reason: DisconnectFailReason,
    /// Disconnect explanation message displayed to the user.
    pub messages: Option<DisconnectPacketMessages>,
}

impl CDisconnect {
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

impl PacketWrite for CDisconnect {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.reason.write(writer)?;

        // `oneOf<DisconnectPacketMessages, null>` w/ varuint32 discriminator
        // Essentially optional, but inverted.
        if let Some(messages) = &self.messages {
            VarUInt(0).write(writer)?;
            messages.write(writer)?;
        } else {
            VarUInt(1).write(writer)?;
        }

        Ok(())
    }
}
