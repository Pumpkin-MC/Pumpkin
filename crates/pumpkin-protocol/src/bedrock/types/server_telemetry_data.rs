use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct ServerTelemetryData {
    pub server_id: String,
    pub scenario_id: String,
    pub world_id: String,
    pub owner_id: String,
}
