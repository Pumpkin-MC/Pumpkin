use std::io::{Error, Read, Write};

use crate::serial::{PacketRead, PacketWrite};

pub struct Color(pub [u8; 4]); // ARGB

impl From<[u8; 4]> for Color {
    fn from(value: [u8; 4]) -> Self {
        Color(value)
    }
}

impl PacketWrite for Color {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.0.write(writer)
    }
}

impl PacketRead for Color {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Color(<[u8; 4]>::read(reader)?))
    }
}
