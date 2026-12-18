use crate::serial::PacketWrite;

#[derive(PacketWrite, Debug)]
pub struct MovePlayerTeleportData {
    /// Cause of the teleportation (present when mode is `MODE_TELEPORT`).
    pub teleport_cause: i32,
    /// Entity type that triggered the teleportation.
    pub teleport_source_entity_type: i32,
}
