use crate::serial::PacketWrite;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum RewindType {
    Player,
    Vechicle,
}
