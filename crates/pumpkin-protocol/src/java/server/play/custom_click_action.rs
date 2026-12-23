use crate::{
    ServerPacket, VarInt,
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_data::packet::serverbound::play::CUSTOM_CLICK_ACTION;
use pumpkin_macros::java_packet;
use pumpkin_nbt::{BYTE_ID, END_ID, LONG_ARRAY_ID};
use pumpkin_util::version::JavaMinecraftVersion;

const MAX_PAYLOAD_SIZE: usize = 65_536;

#[java_packet(CUSTOM_CLICK_ACTION)]
pub struct SCustomClickAction<'a> {
    pub action_id: &'a str,
    pub payload: Option<&'a [u8]>,
}

impl<'a> ServerPacket<'a> for SCustomClickAction<'a> {
    fn read(bytebuf: &mut &'a [u8], _version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let action_id = bytebuf.get_str_borrowed()?;
        let length = bytebuf.get_var_int()?.0;
        let tag = bytebuf.read_remaining_slice_borrowed(MAX_PAYLOAD_SIZE)?;
        if usize::try_from(length) != Ok(tag.len()) {
            return Err(ReadingError::Message(
                "Invalid custom click payload length".into(),
            ));
        }
        let payload = match tag {
            [END_ID] => None,
            [BYTE_ID..=LONG_ARRAY_ID, _, ..] => Some(tag),
            _ => return Err(ReadingError::Message("Invalid custom click tag".into())),
        };
        Ok(Self { action_id, payload })
    }
}

impl crate::ClientPacket for SCustomClickAction<'_> {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        _version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        let tag = match self.payload {
            None => &[END_ID][..],
            Some(tag @ [BYTE_ID..=LONG_ARRAY_ID, _, ..]) if tag.len() <= MAX_PAYLOAD_SIZE => tag,
            Some(_) => return Err(WritingError::Message("Invalid custom click payload".into())),
        };
        write.write_string(self.action_id)?;
        write.write_var_int(&VarInt(tag.len() as i32))?;
        write.write_slice(tag)
    }
}

#[cfg(test)]
mod tests {
    use super::SCustomClickAction;
    use crate::{ClientPacket, ServerPacket, java::server::config};
    use pumpkin_util::version::JavaMinecraftVersion::V_26_4;

    #[test]
    fn round_trips_vanilla_clicks() {
        let mut tag = b"\x08\x00\x7d".to_vec();
        tag.extend([b'a'; 125]);
        let long = [&b"\x09test:open\x80\x01"[..], &tag].concat();
        for (wire, expected) in [
            (&b"\x09test:open\x01\x00"[..], None),
            (long.as_slice(), Some(tag.as_slice())),
        ] {
            let mut input = wire;
            let play = SCustomClickAction::read(&mut input, &V_26_4).unwrap();
            assert_eq!(play.payload, expected);
            let mut encoded = Vec::new();
            play.write_packet_data(&mut encoded, &V_26_4).unwrap();
            assert_eq!(encoded, wire);

            let mut input = wire;
            let config = config::SCustomClickAction::read(&mut input, &V_26_4).unwrap();
            assert_eq!(config.payload, expected);
            encoded.clear();
            config.write_packet_data(&mut encoded, &V_26_4).unwrap();
            assert_eq!(encoded, wire);
        }
    }

    #[test]
    fn rejects_invalid_payload_lengths() {
        let mut tag = b"\x07\x00\x00\xff\xfc".to_vec();
        tag.resize(65_537, 0);
        let oversized = [&b"\x09test:open\x81\x80\x04"[..], &tag].concat();
        for wire in [&b"\x09test:open\x02\x00"[..], &oversized] {
            let mut input = wire;
            assert!(SCustomClickAction::read(&mut input, &V_26_4).is_err());
            let mut input = wire;
            assert!(config::SCustomClickAction::read(&mut input, &V_26_4).is_err());
        }
        let packet = SCustomClickAction {
            action_id: "test:open",
            payload: Some(&tag),
        };
        assert!(packet.write_packet_data(std::io::sink(), &V_26_4).is_err());
    }
}
