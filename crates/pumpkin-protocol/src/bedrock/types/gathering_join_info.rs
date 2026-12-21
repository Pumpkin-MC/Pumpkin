use uuid::Uuid;

use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct GatheringJoinInfo {
    experience_id: Uuid,
    #[serial(max_length = 29)]
    experience_name: String,
    world_id: Option<Uuid>,
    world_name: Option<String>,
    #[serial(max_length = 60)]
    creator_id: String,
    target_id: Option<Uuid>,
    scenario_id: Option<String>,
    server_id: Option<String>,
}
