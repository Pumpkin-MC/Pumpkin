use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct SyncedPlayerMovementSettings {
    /// Number of movement ticks kept in rewind history for server authoritative movement.
    #[serial(varint)]
    pub rewind_history_size: i32,
    /// True if block breaking progress is checked and controlled by the server.
    pub server_authoritative_block_breaking: bool,
}
