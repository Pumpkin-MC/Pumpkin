use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite)]
pub struct ServerSoundHandle(pub u64);

impl From<u64> for ServerSoundHandle {
    fn from(value: u64) -> Self {
        Self(value)
    }
}
