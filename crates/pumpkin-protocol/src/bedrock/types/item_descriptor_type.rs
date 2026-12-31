use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum ItemDescriptorType {
    Empty,
    ItemName,
    Molang,
    ItemTag,
}
