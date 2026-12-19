use std::io::{Error, Read, Write};

use crate::{
    codec::var_int::VarInt,
    serial::{PacketRead, PacketWrite},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectFailReason {
    Unknown,
    ThirdPartyNoInternet,
    /// Preserve codes reported by clients that Pumpkin does not name yet.
    Other(i32),
}

impl From<i32> for DisconnectFailReason {
    fn from(code: i32) -> Self {
        match code {
            0 => Self::Unknown,
            5 => Self::ThirdPartyNoInternet,
            code => Self::Other(code),
        }
    }
}

impl From<DisconnectFailReason> for i32 {
    fn from(reason: DisconnectFailReason) -> Self {
        match reason {
            DisconnectFailReason::Unknown => 0,
            DisconnectFailReason::ThirdPartyNoInternet => 5,
            DisconnectFailReason::Other(code) => code,
        }
    }
}

impl PacketRead for DisconnectFailReason {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        Ok(VarInt::read(reader)?.0.into())
    }
}

impl PacketWrite for DisconnectFailReason {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt((*self).into()).write(writer)
    }
}
