use pumpkin_util::Hand;

use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum HandSlot {
    Mainhand,
    Offhand,
}

impl From<Hand> for HandSlot {
    fn from(value: Hand) -> Self {
        match value {
            Hand::Left => Self::Offhand,
            Hand::Right => Self::Mainhand,
        }
    }
}
