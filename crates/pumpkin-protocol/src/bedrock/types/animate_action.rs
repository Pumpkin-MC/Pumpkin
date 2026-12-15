use crate::serial::{PacketRead, PacketWrite};

/// Animation action performed on an actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum AnimateAction {
    NoAction = 0,
    /// Arm swinging animation.
    SwingArm = 1,
    /// Waking up from bed animation.
    WakeUp = 3,
    /// Critical hit particle burst.
    CriticalHit = 4,
    /// Magic critical hit sparkle burst.
    MagicCriticalHit = 5,
}
