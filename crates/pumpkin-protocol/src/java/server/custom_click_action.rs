use crate::{
    VarInt,
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_nbt::{BYTE_ID, END_ID, LONG_ARRAY_ID};

const MAX_PAYLOAD_SIZE: usize = 65_536;

const fn is_present_tag(payload: &[u8]) -> bool {
    matches!(payload, [BYTE_ID..=LONG_ARRAY_ID, _, ..])
}

pub(super) fn read_payload<'a>(input: &mut &'a [u8]) -> Result<Option<&'a [u8]>, ReadingError> {
    let length = input.get_var_int()?.0;
    let payload = input.read_remaining_slice_borrowed(MAX_PAYLOAD_SIZE)?;
    if usize::try_from(length) != Ok(payload.len()) {
        return Err(ReadingError::Message(
            "Invalid custom click payload length".into(),
        ));
    }
    match payload {
        [END_ID] => Ok(None),
        tag if is_present_tag(tag) => Ok(Some(tag)),
        _ => Err(ReadingError::Message("Invalid custom click tag".into())),
    }
}

pub(super) fn write_payload(
    mut write: impl std::io::Write,
    payload: Option<&[u8]>,
) -> Result<(), WritingError> {
    let tag = match payload {
        None => &[END_ID][..],
        Some(tag) if tag.len() <= MAX_PAYLOAD_SIZE && is_present_tag(tag) => tag,
        Some(_) => return Err(WritingError::Message("Invalid custom click payload".into())),
    };
    write.write_var_int(&VarInt(tag.len() as i32))?;
    write.write_slice(tag)
}

#[cfg(test)]
mod tests {
    use crate::{
        ClientPacket, ServerPacket,
        java::server::{config, play},
    };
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
            let packet = play::SCustomClickAction::read(&mut input, &V_26_4).unwrap();
            assert_eq!(packet.payload, expected);
            let mut encoded = Vec::new();
            packet.write_packet_data(&mut encoded, &V_26_4).unwrap();
            assert_eq!(encoded, wire);
            let config =
                config::SCustomClickAction::read(&mut encoded.as_slice(), &V_26_4).unwrap();
            assert_eq!(config.payload, expected);
        }
    }

    #[test]
    fn rejects_invalid_payload_lengths() {
        assert!(super::read_payload(&mut &b"\x02\x00"[..]).is_err());
        let mut tag = b"\x07\x00\x00\xff\xfc".to_vec();
        tag.resize(65_537, 0);
        let wire = [&b"\x81\x80\x04"[..], &tag].concat();
        assert!(super::read_payload(&mut wire.as_slice()).is_err());
        assert!(super::write_payload(std::io::sink(), Some(&tag)).is_err());
    }
}
