use crate::serial::PacketWrite;

/// Pose/emote the entity displays while riding the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum PassengerOfBlockEmote {
    Standing = 0,
    Riding = 1,
    Laying = 2,
}
