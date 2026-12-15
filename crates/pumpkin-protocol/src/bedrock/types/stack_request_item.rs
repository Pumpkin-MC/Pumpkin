use std::io::{Error, ErrorKind, Read};

use crate::{VarInt, codec::var_uint::VarUInt, serial::PacketRead};

#[derive(Debug)]
pub struct StackRequestItem {
    pub identifier: Option<String>,
    pub metadata_value: VarInt,
    pub count: u16,
    pub block_runtime_id: VarUInt,
    pub extra_data: Vec<u8>,
}

impl PacketRead for StackRequestItem {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let descriptor_type = VarUInt::read(reader)?.0;
        let _legacy_type = u8::read(reader)?;
        let (identifier, metadata_value) = match descriptor_type {
            0 => (None, VarInt(0)),
            1 => (Some(String::read(reader)?), VarInt::read(reader)?),
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("unknown stack request item descriptor type {descriptor_type}"),
                ));
            }
        };
        let count = i16::read(reader)? as u16;
        let block_runtime_id = VarUInt::read(reader)?;
        let data_len = VarUInt::read(reader)?.0 as usize;
        if data_len > 1_048_576 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "extra_data length exceeds limit",
            ));
        }
        let mut extra_data = vec![0; data_len];
        reader.read_exact(&mut extra_data)?;
        Ok(Self {
            identifier,
            metadata_value,
            count,
            block_runtime_id,
            extra_data,
        })
    }
}
