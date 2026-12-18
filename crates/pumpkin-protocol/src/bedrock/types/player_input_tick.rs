use std::io::{Error, Write};

use crate::{codec::var_ulong::VarULong, serial::PacketWrite};

#[derive(Debug)]
pub struct PlayerInputTick(pub u64);

impl From<u64> for PlayerInputTick {
    fn from(value: u64) -> Self {
        PlayerInputTick(value)
    }
}

impl PacketWrite for PlayerInputTick {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarULong(self.0).write(writer)
    }
}
