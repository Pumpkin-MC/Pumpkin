use std::io::{Error, ErrorKind, Read};

use crate::{codec::var_uint::VarUInt, serial::PacketRead};

#[derive(Debug)]
pub struct LegacySetItemSlot {
    pub container_id: u8,
    pub slots: Vec<u8>,
}

pub(in crate::bedrock) const MAX_COLLECTION_LENGTH: u32 = 1024;

pub(in crate::bedrock) fn collection_length<R: Read>(
    reader: &mut R,
    name: &str,
    max: u32,
) -> Result<usize, Error> {
    let len = VarUInt::read(reader)?.0;
    if len > max {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{name} length {len} exceeds {max}"),
        ));
    }
    Ok(len as usize)
}

impl PacketRead for LegacySetItemSlot {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let container_id = u8::read(reader)?;
        let len = collection_length(reader, "legacy item slots", MAX_COLLECTION_LENGTH)?;
        let mut slots = Vec::with_capacity(len);
        for _ in 0..len {
            slots.push(u8::read(reader)?);
        }
        Ok(Self {
            container_id,
            slots,
        })
    }
}
