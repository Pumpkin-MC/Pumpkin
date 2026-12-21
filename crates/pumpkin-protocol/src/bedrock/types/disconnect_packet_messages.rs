use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, PartialEq, Eq, PacketRead, PacketWrite)]
pub struct DisconnectPacketMessages {
    pub message: String,
    pub filtered_message: String,
}

#[derive(Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u32)]
#[serial(varint)]
pub enum DisconnectMessages {
    Message(DisconnectPacketMessages) = 0,
    Empty = 1,
}
