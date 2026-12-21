use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, PartialEq, Eq, PacketRead, PacketWrite)]
pub struct DisconnectPacketMessages {
    pub message: String,
    pub filtered_message: String,
}
