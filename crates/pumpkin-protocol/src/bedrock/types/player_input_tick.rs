use crate::serial::PacketWrite;

#[derive(Debug, PacketWrite)]
pub struct PlayerInputTick(#[serial(varint)] pub u64);

impl From<u64> for PlayerInputTick {
    fn from(value: u64) -> Self {
        Self(value)
    }
}
