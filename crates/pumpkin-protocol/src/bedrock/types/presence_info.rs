use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct PresenceInfo {
    experience_name: String,
    world_name: String,
}
