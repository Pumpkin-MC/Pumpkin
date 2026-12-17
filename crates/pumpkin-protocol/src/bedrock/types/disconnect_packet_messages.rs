use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct DisconnectPacketMessages {
    pub message: String,
    pub filtered_message: String,
}
