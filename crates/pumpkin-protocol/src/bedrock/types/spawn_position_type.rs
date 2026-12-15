use crate::serial::PacketWrite;

/// Scope of the spawn position update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(i32)]
#[serial(varint)]
pub enum SpawnPositionType {
    /// Sets an individual player respawn point (e.g. bed or respawn anchor).
    PlayerRespawn,
    /// Sets the global world spawn point, also updating compass direction.
    WorldRespawn,
}
