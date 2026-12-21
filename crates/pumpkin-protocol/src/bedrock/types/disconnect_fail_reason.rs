use crate::serial::{PacketRead, PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum DisconnectFailReason {
    Unknown = 0,
    ThirdPartyNoInternet = 5,
    /// Preserve codes reported by clients that Pumpkin does not name yet.
    #[serial(other)]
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
