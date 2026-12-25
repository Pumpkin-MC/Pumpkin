use crate::serial::PacketRead;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead)]
#[repr(u8)]
pub enum HandSlot {
    Mainhand,
    Offhand,
}
