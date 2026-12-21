use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct PresenceInfo {
    rich_presence_id: Option<String>,
}
