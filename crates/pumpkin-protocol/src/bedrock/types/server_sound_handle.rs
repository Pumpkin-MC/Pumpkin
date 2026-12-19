use std::io::{Error, Write};

use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerSoundHandle(pub u64);

impl From<u64> for ServerSoundHandle {
    fn from(value: u64) -> Self {
        ServerSoundHandle(value)
    }
}

impl PacketWrite for ServerSoundHandle {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.0.write(writer)
    }
}
