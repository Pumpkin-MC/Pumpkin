use crate::{VarInt, serial::PacketWrite};

#[derive(PacketWrite)]
pub struct SyncedPlayerMovementSettings {
    /// Number of movement ticks kept in rewind history for server authoritative movement.
    pub rewind_history_size: VarInt,
    /// True if block breaking progress is checked and controlled by the server.
    pub server_authoritative_block_breaking: bool,
}
