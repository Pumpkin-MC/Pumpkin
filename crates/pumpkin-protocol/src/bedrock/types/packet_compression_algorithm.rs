use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite)]
#[repr(u16)]
pub enum PacketCompressionAlgorithm {
    ZLib,
    Snappy,
    None = 65535,
}
