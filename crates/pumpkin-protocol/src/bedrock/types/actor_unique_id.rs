// Last verified for v2259

use std::io::{Error, Read, Write};

use crate::{
    codec::var_long::VarLong,
    serial::{PacketRead, PacketWrite},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorUniqueID(pub i64);

impl From<i64> for ActorUniqueID {
    fn from(value: i64) -> Self {
        ActorUniqueID(value)
    }
}

impl PacketWrite for ActorUniqueID {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarLong(self.0).write(writer)
    }
}

impl PacketRead for ActorUniqueID {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(Self(VarLong::read(reader)?.0))
    }
}
