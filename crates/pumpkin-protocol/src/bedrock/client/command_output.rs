// Last verified for v2225

use pumpkin_macros::packet;
use std::io::{self, Write};

use crate::{bedrock::server::command_request::CommandOriginData, serial::PacketWrite};

/// Returns a command's result to the client that submitted it.
#[packet(79)]
pub struct CCommandOutput<'a> {
    pub origin: &'a CommandOriginData<'a>,
    pub success_count: u32,
    pub data_set: String,
}

impl PacketWrite for CCommandOutput<'_> {
    fn write<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        self.origin.r#type.write(writer)?;
        self.origin.uuid.write(writer)?;
        self.origin.request_id.write(writer)?;
        self.origin.player_id.write(writer)?;
        "dataset".write(writer)?;
        self.success_count.write(writer)?;
        0u8.write(writer)?; // No chat output messages.
        true.write(writer)?; // Data set present.
        self.data_set.write(writer)
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    #[test]
    fn writes_the_origin_and_correlated_result() -> io::Result<()> {
        let wire_uuid = *b"\x10\x21\x32\x43\x54\x65\x76\x87\x98\xa9\xba\xcb\xdc\xed\xfe\x0f";
        let origin = CommandOriginData {
            r#type: Cow::Borrowed("automationplayer"),
            uuid: uuid::Uuid::from_bytes(wire_uuid),
            request_id: Cow::Borrowed("request"),
            player_id: 0,
        };
        let packet = CCommandOutput {
            origin: &origin,
            success_count: 1,
            data_set: "{}".to_owned(),
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes)?;
        let expected = [
            b"\x10automationplayer".as_slice(),
            &wire_uuid,
            b"\x07request\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x07dataset\x01\x00\x00\x00\x00\x01\x02{}",
        ]
        .concat();
        assert_eq!(bytes, expected);
        Ok(())
    }
}
