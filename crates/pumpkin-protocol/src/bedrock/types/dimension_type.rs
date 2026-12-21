// Last verified for v2259

use std::io::{Error, Read, Write};

use crate::{
    VarInt,
    serial::{PacketRead, PacketWrite},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionType(pub i32);

impl From<i32> for DimensionType {
    fn from(value: i32) -> Self {
        Self(value)
    }
}

impl PacketWrite for DimensionType {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.0).write(writer)
    }
}

impl PacketRead for DimensionType {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self(VarInt::read(reader)?.0))
    }
}
