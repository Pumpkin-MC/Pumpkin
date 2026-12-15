use std::io::{Error, Write};

use crate::serial::PacketWrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CreativeCategory {
    All,
    Construction,
    Nature,
    Equipment,
    Items,
    ItemCommandOnly,
    Undefined,
}

impl PacketWrite for CreativeCategory {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Construction
            | Self::Nature
            | Self::Equipment
            | Self::Items
            | Self::ItemCommandOnly => (*self as u8).write(writer),
            _ => Err(Error::other("Invalid CreativeCategory to send")),
        }
    }
}
