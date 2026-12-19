// Last verified for v2259

use std::io::{Error, Read, Write};

use crate::{
    codec::var_ulong::VarULong,
    serial::{PacketRead, PacketWrite},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorRuntimeID(pub u64);

impl From<u64> for ActorRuntimeID {
    fn from(value: u64) -> Self {
        ActorRuntimeID(value)
    }
}

impl PacketWrite for ActorRuntimeID {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarULong(self.0).write(writer)
    }
}

impl PacketRead for ActorRuntimeID {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self(VarULong::read(reader)?.0))
    }
}
