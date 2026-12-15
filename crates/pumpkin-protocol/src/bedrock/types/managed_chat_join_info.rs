use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct ManagedChatJoinInfo {
    enabled: bool,
}
