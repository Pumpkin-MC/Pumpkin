use std::io::{Error, ErrorKind, Read};

use crate::{codec::var_uint::VarUInt, serial::PacketRead};

#[derive(Debug, PacketRead)]
pub struct LegacySetItemSlot {
    pub container_id: u8,
    #[serial(max_items = MAX_COLLECTION_LENGTH)]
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
