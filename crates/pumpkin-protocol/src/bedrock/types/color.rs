use crate::serial::{PacketRead, PacketWrite};

#[derive(PacketRead, PacketWrite)]
pub struct Color(pub [u8; 4]); // ARGB

impl From<[u8; 4]> for Color {
    fn from(value: [u8; 4]) -> Self {
        Self(value)
    }
}
