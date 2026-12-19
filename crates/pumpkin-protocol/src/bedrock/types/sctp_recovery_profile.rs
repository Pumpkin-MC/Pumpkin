use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum SctpRecoveryProfile {
    Default,
    Fast,
    Balanced,
}
