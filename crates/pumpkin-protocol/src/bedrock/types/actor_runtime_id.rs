// Last verified for v2259

use std::io::{Error, Write};

use crate::{codec::var_ulong::VarULong, serial::PacketWrite};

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
