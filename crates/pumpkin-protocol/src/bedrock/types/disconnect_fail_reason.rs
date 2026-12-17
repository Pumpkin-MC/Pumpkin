use pumpkin_macros::TryFromRepr;

use crate::serial::PacketWrite;

#[derive(Clone, Copy, PacketWrite, TryFromRepr)]
#[repr(i32)]
#[serial(varint)]
pub enum DisconnectFailReason {
    Unknown,
    ThirdPartyNoInternet = 5,
}
