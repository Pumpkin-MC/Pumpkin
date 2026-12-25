use crate::serial::PacketWrite;

/// A resource pack UUID paired with its semantic version string.
#[derive(PacketWrite)]
pub struct PackIdVersion {
    /// Unique identifier for the pack.
    pub pack_uuid: uuid::Uuid,
    /// Semantic version string (e.g. `1.0.0`).
    pub pack_version: String,
}

impl PackIdVersion {
    #[must_use]
    pub const fn new(pack_uuid: uuid::Uuid, pack_version: String) -> Self {
        Self {
            pack_uuid,
            pack_version,
        }
    }
}
