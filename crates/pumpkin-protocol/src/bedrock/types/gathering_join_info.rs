use uuid::Uuid;

use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct GatheringJoinInfo {
    experience_id: Uuid,
    #[serial(min_length = 1, max_length = 29)]
    experience_name: String,
    world_id: Option<Uuid>,
    #[serial(min_length = 1, max_length = 29)]
    world_name: Option<String>,
    #[serial(min_length = 1, max_length = 60)]
    creator_id: String,
    target_id: Option<Uuid>,
    #[serial(min_length = 1, max_length = 100)]
    scenario_id: Option<String>,
    #[serial(min_length = 1, max_length = 100)]
    server_id: Option<String>,
}
