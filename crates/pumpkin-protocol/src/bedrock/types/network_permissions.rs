use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct NetworkPermissions {
    /// Whether entity and environment sounds are validated by the server.
    pub server_auth_sounds: bool,
}
