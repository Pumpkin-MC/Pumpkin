use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct PresenceInfo {
    #[serial(max_length = 50)]
    rich_presence_id: Option<String>,
}
