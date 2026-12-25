use crate::serial::PacketWrite;

/// Identifies a specific pack instance and sub-pack layer in the active resource pack stack.
#[derive(PacketWrite)]
pub struct PackInstanceId {
    /// UUID string of the resource pack.
    pub pack_id: String,
    /// Semantic version string.
    pub version: String,
    /// Sub-pack configuration name.
    pub sub_pack_name: String,
}
