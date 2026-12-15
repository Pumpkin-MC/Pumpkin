use crate::serial::{PacketRead, PacketWrite};

/// Lifecycle stage for player respawning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[repr(u8)]
pub enum RespawnState {
    /// Server is searching for a valid spawn position point.
    SearchingForSpawn,
    /// Server indicates client is ready to spawn at target coordinates.
    ReadyToSpawn,
    /// Client confirms it has loaded the surrounding world and is ready to spawn.
    ClientReadyToSpawn,
}
