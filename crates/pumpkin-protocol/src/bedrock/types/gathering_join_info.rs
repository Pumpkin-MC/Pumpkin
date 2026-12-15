use uuid::Uuid;

use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct GatheringJoinInfo {
    experience_id: Uuid,
    experience_name: String,
    experience_world_id: Uuid,
    experience_world_name: String,
    creator_id: String,
    unknown_uuid_1: Uuid,
    unknown_uuid_2: Uuid,
    server_id: String,
}
