use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite)]
pub struct PlayerScoreboardId(#[serial(varint)] pub i64);

impl From<i64> for PlayerScoreboardId {
    fn from(value: i64) -> Self {
        Self(value)
    }
}
